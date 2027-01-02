//! `verification` toolset — DRC, net lengths and clearance checks. The design
//! rule, KiCad UI and routing-pattern tools here are served in `pcb_rules`,
//! `editor_navigation` and `pcb_routing`.
//!
//! DRC delegates to `kicad-cli`. Design rules are read/written as S-expressions.
//! KiCAD UI management uses process inspection + subprocess spawning.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::pcb_board::{
    BoardWrite, attempt_ipc_write_or_file, block_tag, preflight_refusal_kind,
};
use crate::tools::pcb_components::escape_sexp_string;
use crate::tools::{
    ContextInternals, ToolContext, ToolDef, get_path, invalid_arg, opt_str, require_f64,
    require_str,
};
use copperpour_sexp::board::{exact_coordinate_pair, footprint_reference_str};
use copperpour_sexp::geometry::round6;
use copperpour_sexp::net::{collect_net_keys, names_nets_in_place, net_name};
use copperpour_sexp::writer::{
    SexpEdit, apply_edits, find_direct_child_blocks, new_uuid, read_consistent,
    write_atomic_if_unchanged,
};
use copperpour_sexp::{SexpError, SexpNode, parse_sexp};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::task;

// ─── Tool definitions ─────────────────────────────────────────────────────────

pub fn tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "run_drc",
            "Run the Design Rule Check on the PCB and return structured violation results, \
             with error/warning counts overall and by rule, and optional result filtering by rule. Prefer this over \
             `get_drc_violations` — they run the same underlying \
             kicad-cli check, but `run_drc` returns a cleaner breakdown. KiCad runs the \
             complete configured DRC ruleset; kicad-cli has no per-test selector. \
             `ignored_checks` lists disabled checks; `rules_at_kicad_limit` names each \
             rule whose count reached KiCad's per-rule limit, a floor. Reports the saved \
             board snapshot checked and whether the requested coverage was complete. \
             `custom_rules_diagnostic` is set when the project's custom rules cannot be taken as checked.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "output": { "type": "string", "description": "Optional path to write DRC report JSON" },
                    "live_board": { "type": "boolean", "default": false, "description": "Run KiCad 11's own DRC on the board open in the PCB Editor, unsaved changes included, without saving. Replaces the editor's DRC markers. Checks zone fills as they are (call refill_zones first) and no schematic parity. Not with sync_live_board, refill_zones or skip_creepage." },
                    "sync_live_board": { "type": "boolean", "default": false, "description": "Bind the requested open board, optionally refill, save and verify its persisted snapshot before CLI DRC. Finish other mutations first." },
                    "refill_zones": { "type": "boolean", "default": false, "description": "Refill before checking: persisted IPC fill with sync_live_board, analysis-only CLI fill otherwise." },
                    "skip_creepage": { "type": "boolean", "default": false, "description": "Check without the project's creepage constraints (KiCad checks creepage single-threaded over every net pair: minutes to hours on a large board). Every other rule still applies; the result says creepage_skipped. For iterations only: run the full DRC before manufacturing." },
                    "severity": {
                        "type": "string",
                        "description": "Minimum violation severity to include: 'error', 'warning' (default), 'info'",
                        "default": "warning"
                    },
                    "rules": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Include only exact, case-sensitive rule names in the returned results and by_rule summary. Omit for all rules; [] selects none; duplicate names are coalesced. KiCad 11 reports text_thickness as line_width. Does not limit KiCad checks or the complete output report."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum violations to display (0 for counts only). Full DRC and output report are unaffected.",
                        "minimum": 0,
                        "default": 50
                    }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_run_drc(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
        super::pcb_export::drc_violations_tool(),
        super::drc_severity::tool(),
        super::drc_exclusions::tool(),
        super::drc_exclusion_edit::add_tool(),
        super::drc_exclusion_edit::remove_tool(),
        super::pcb_zone_stitching::reference_planes_tool(),
        super::net_lengths::tool(),
        tool!(
            "check_clearance",
            "Measure spacing between two footprints on the requested board. `mode: anchor` \
             (the compatibility default) returns straight-line placement-anchor distance. \
             `mode: courtyard` returns edge-to-edge distance between transformed, authored \
             courtyard bounding boxes for same-side footprints. It refuses missing or \
             malformed courtyard geometry and does not substitute pads or anchors. Neither \
             mode measures pad, trace or copper clearance; use `run_drc` for electrical \
             clearance and `get_component_pads` for pad geometry. Reads the live KiCad board \
             when open, otherwise the saved file ('board_source' selects auto, live, or \
             saved), and reports the source.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "ref1":  { "type": "string", "description": "First component reference (e.g. 'U1')" },
                    "ref2":  { "type": "string", "description": "Second component reference (e.g. 'C1')" },
                    "mode": {
                        "type": "string",
                        "enum": ["anchor", "courtyard"],
                        "default": "anchor",
                        "description": "anchor: placement-origin distance; courtyard: authored courtyard bbox edge distance"
                    },
                    "board_source": super::board_source::board_source_schema()
                },
                "required": ["board", "ref1", "ref2"]
            }),
            |args, ctx| async move { handle_check_clearance(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
    ]
}

/// The KiCad UI tools, served in the `editor_navigation` toolset.
pub fn kicad_ui_tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "check_kicad_ui",
            "Check whether the KiCad GUI application is running and whether IPC responds within a bounded timeout. When IPC does not answer, ipc_failure.kind says why: not_configured, no_listener, access_denied (the operating system refused this account; likely a different account or a restrictive ACL, as with a sandboxed client), handshake_failed (the listener did not complete NNG's handshake, so it is probably not KiCad; this takes NNG's 10 s limit, so pass timeout_seconds above 10 to see it), transport_error, or request_failed (the request did not complete and may have reached the endpoint; an explicit KiCad status such as AS_NOT_READY proves receipt, a timeout or malformed reply does not), and ipc_failure.recovery provides structured cause, mutation_outcome, retry_safe, next_steps, and troubleshooting_url. ipc_failure is null when no kind was established: the Ping succeeded with AS_OK, or this check's own timeout expired first (timed_out: true).",
            json!({
                "type": "object",
                "properties": {
                    "timeout_seconds": {
                        "type": "integer",
                        "description": "Timeout for the health check in seconds",
                        "minimum": 1,
                        "maximum": 300,
                        "default": 5
                    }
                },
                "required": []
            }),
            |args, ctx| async move { handle_check_kicad_ui(args, ctx).await }
        ),
        tool!(
            "launch_kicad_ui",
            "Launch the KiCAD GUI application and optionally open a project file. When KiCad \
             exits during startup, the error quotes its stderr; on Linux it also says when the \
             server has no DISPLAY or WAYLAND_DISPLAY, as when it runs from an SSH session.",
            json!({
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Path to .kicad_pro file to open (optional)" },
                    "display": {
                        "type": "string",
                        "description": "X display to open KiCad on, such as \":0\" for the desktop when the server runs from an SSH session. Local displays only (:N or :N.S). Sets DISPLAY and GDK_BACKEND=x11 and unsets WAYLAND_DISPLAY for KiCad, so GTK uses X11 (Xwayland on a Wayland desktop); KiCad takes XAUTHORITY from the server's environment. Linux and other X11 systems only: refused on Windows and macOS."
                    },
                    "wait_ready": {
                        "type": "boolean",
                        "description": "Wait until KiCAD IPC is responsive before returning",
                        "default": true
                    },
                    "timeout_seconds": {
                        "type": "integer",
                        "description": "Maximum wait time in seconds",
                        "default": 30
                    }
                },
                "required": []
            }),
            |args, ctx| async move { handle_launch_kicad_ui(args, ctx).await }
        ),
        tool!(
            "open_board",
            "Open a .kicad_pcb in KiCad's PCB editor (pcbnew) and wait until a KiCad IPC \
             endpoint reports that exact board; when several endpoints answer, the calls \
             that follow use that one. An endpoint already holding the board is used \
             without starting an editor. requested_open is false, with a note, when none \
             reports it within timeout_seconds.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to the .kicad_pcb file to open" },
                    "display": {
                        "type": "string",
                        "description": "X display to open the editor on, as launch_kicad_ui takes it. Linux and other X11 systems only: refused on Windows and macOS."
                    },
                    "timeout_seconds": {
                        "type": "integer",
                        "description": "Maximum wait for the board, in seconds",
                        "minimum": 1,
                        "maximum": 300,
                        "default": 30
                    }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_open_board(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::EditorLifecycle),
    ]
}

/// `copy_routing_pattern`, served in the `pcb_routing` toolset.
pub(super) fn copy_routing_pattern_tool() -> ToolDef {
    tool!(
        "copy_routing_pattern",
        "Copy segments, arcs and vias inside a source region of a board, shifted by (dest_x - \
         src_x1, dest_y - src_y1). An item is copied when all of its points (segment \
         start/end, arc start/mid/end, via position) are inside the region, edges included. \
         Crossing items are listed in `excluded_crossing` and not copied. KiCad 11 stitching \
         or guard area vias are listed in `excluded_generated` and not copied. Copies get \
         fresh UUIDs. When KiCad has the board open, copies go into it as one unsaved undo \
         step and are read back. If any copy would touch a pad, track, arc or via of another net \
         or with no net, the call is refused with `plan_blocked` and nothing is written (zones and \
         clearance are not checked). On KiCad before 10.0.7, `not_carried` names items with \
         settings the API cannot copy. When the board is closed, copies are written to the \
         file without that check.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "src_x1": { "type": "number", "description": "Source region bounding box min X" },
                "src_y1": { "type": "number", "description": "Source region bounding box min Y" },
                "src_x2": { "type": "number", "description": "Source region bounding box max X" },
                "src_y2": { "type": "number", "description": "Source region bounding box max Y" },
                "dest_x": { "type": "number", "description": "Destination anchor X (maps to src_x1)" },
                "dest_y": { "type": "number", "description": "Destination anchor Y (maps to src_y1)" },
                "net_map": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Optional mapping from source net names to destination net names"
                }
            },
            "required": ["board", "src_x1", "src_y1", "src_x2", "src_y2", "dest_x", "dest_y"]
        }),
        |args, ctx| async move { handle_copy_routing_pattern(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback)
}

/// The design rule tools, served in the `pcb_rules` toolset.
pub(super) fn design_rule_tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "set_design_rules",
            "Set board-level design rules (clearance, trace width, minimum drill size, \
             via size, via annular width, hole clearance, copper-to-edge clearance, silkscreen \
             text minima). When the exact board is open in KiCad 11, updates the live board's \
             design rules over IPC (source 'ipc', saved false; the PCB Editor writes them to the \
             project file when it saves the board, but kicad-cli api-server 11.0.0-rc1 does \
             not, so check with get_design_rules(board_source='saved') after saving), \
             preserving unrequested constraints, predefined sizes, solder mask/paste \
             defaults, teardrops, via protection, DRC exclusions, and DRC severities, except \
             that a check KiCad's API has no name for (via_stitch_overlap in 11.0.0-rc1) goes \
             back to error, which warnings reports. While \
             KiCad 10 holds the board open, refuses with conflict (never writing the project \
             file, which KiCad would overwrite on save). When no live KiCad holds the board \
             (and it was not previously observed live, or KiCad closed it cleanly since), \
             writes the sibling KiCAD project file \
             (source 'file', saved true, fallback_reason); setting min_text_thickness in a \
             section without meta records meta.version 2 (reported in changed as \
             meta.version = 2) even when the value is already there, so KiCad 11 migrates \
             it. On the file path, refuses while KiCad holds the project \
             (its ~<project>.kicad_pro.lck), because pcbnew and Eeschema rewrite the project \
             file from their own copy when they save.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "min_clearance": { "type": "number", "minimum": 0, "maximum": 25, "description": "Minimum clearance in mm (0 to 25, the range KiCad loads)" },
                    "min_trace_width": { "type": "number", "minimum": 0, "maximum": 25, "description": "Minimum trace width in mm (0 to 25, the range KiCad loads)" },
                    "min_via_drill": { "type": "number", "minimum": 0, "maximum": 25, "description": "Minimum drill diameter in mm for via and pad holes, except microvias (0 to 25, the range KiCad loads). This is Board Setup's 'Minimum drill size' ('Minimum through hole' in KiCad 9), min_through_hole_diameter in the project file; DRC reports smaller holes as drill_out_of_range." },
                    "min_through_hole_diameter": { "type": "number", "minimum": 0, "maximum": 25, "description": "KiCad's name for min_via_drill, setting the same rule; `rules` returns it as min_via_drill. Give either one; two different values are refused." },
                    "min_via_size": { "type": "number", "minimum": 0, "maximum": 25, "description": "Minimum via pad diameter in mm (0 to 25, the range KiCad loads)" },
                    "min_hole_to_hole": { "type": "number", "minimum": 0, "maximum": 10, "description": "Minimum hole-to-hole clearance in mm (0 to 10, the range KiCad loads)" },
                    "min_via_annular_width": { "type": "number", "minimum": 0, "maximum": 25, "description": "Board-wide minimum annular ring width in mm for vias and plated through-hole pads (0 to 25, the range KiCad loads). A DRC limit only: it resizes no via or pad and does not prove a fab accepts the board." },
                    "min_hole_clearance": { "type": "number", "minimum": 0, "maximum": 100, "description": "Board-wide minimum hole-to-copper clearance in mm (0 to 100, the range KiCad loads). A DRC limit only: it moves no item and does not prove a fab accepts the board." },
                    "min_copper_edge_clearance": { "type": "number", "minimum": -0.01, "maximum": 25, "description": "Board-wide minimum copper-to-board-edge clearance in mm (-0.01 to 25, the range KiCad loads)" },
                    "min_text_height": { "type": "number", "minimum": 0, "maximum": 100, "description": "Board-wide minimum silkscreen text height in mm (0 to 100, the range KiCad loads)" },
                    "min_text_thickness": { "type": "number", "minimum": 0, "maximum": 25, "description": "Board-wide minimum silkscreen text stroke thickness in mm (0 to 25, the range KiCad loads). KiCad 11 calls it min_silk_line_width and checks silkscreen graphics against it too. These minima are DRC limits only: they change no item on the board and do not prove a fab accepts it." }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_set_design_rules(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "get_design_rules",
            "Return the current board-level design rule constraints. 'board_source' selects \
             'auto' (default), 'live', or 'saved'. When 'board_source' is 'auto' or 'live' and \
             the exact board is open in KiCad 11, reads live rules over KiCad 11's IPC API, \
             including unsaved editor changes. 'board_source'='saved' skips IPC and reads the \
             saved sibling .kicad_pro project file even when the board is open. \
             'board_source'='live' never falls back: it refuses with editor_unavailable when \
             KiCad is unreachable, a wrong-document refusal when the board is not open, or \
             unsupported_capability on KiCad 10. Under 'auto', falls back to the saved \
             .kicad_pro file when KiCad is unreachable, the board is not open, or KiCad \
             predates KiCad 11, but refuses with unsafe_file_fallback if the board is lost \
             after a live observation. Reports provenance.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "board_source": super::board_source::board_source_schema()
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_design_rules(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "set_predefined_sizes",
            "Write the PCB editor Pre-defined Sizes list (track widths and via pad/drill \
             pairs) into the sibling .kicad_pro. These populate the Track/Via dropdowns \
             and W/Shift+W while routing; they are not DRC limits and do not change \
             netclasses. A leading 0 mm track and 0/0 via is always kept as the \
             'use netclass' sentinel. Pass only the lists you want to replace. KiCad \
             reads the change on next project open. The board file is not modified. \
             Refuses while KiCad holds the board or the project (its \
             ~<project>.kicad_pro.lck), because pcbnew and Eeschema rewrite the project \
             file from their own copy when they save.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file; the sibling .kicad_pro is edited" },
                    "track_widths": {
                        "type": "array",
                        "description": "Track widths in mm for the router dropdown, excluding the 0 mm netclass sentinel (that row is always prepended). An empty array leaves only the sentinel.",
                        "items": { "type": "number" }
                    },
                    "via_dimensions": {
                        "type": "array",
                        "description": "Via pad/drill pairs in mm for the router dropdown, excluding the 0/0 netclass sentinel (that row is always prepended). An empty array leaves only the sentinel.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "diameter": { "type": "number", "description": "Via pad diameter in mm" },
                                "drill": { "type": "number", "description": "Via drill diameter in mm" }
                            },
                            "required": ["diameter", "drill"]
                        }
                    }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_set_predefined_sizes(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly),
        tool!(
            "get_predefined_sizes",
            "Return the PCB editor Pre-defined Sizes list from the sibling .kicad_pro: \
             track_widths (mm) and via_dimensions (diameter/drill mm), including the \
             0 / 0,0 netclass sentinel KiCad keeps at the front of each list. Reads the \
             saved .kicad_pro file on disk (unsaved editor changes are excluded) and reports \
             provenance.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file; the sibling .kicad_pro is read" }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_predefined_sizes(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::SavedSnapshot),
        tool!(
            "set_layer_constraints",
            "Set per-layer design constraints (e.g. min trace width, clearance) in the sibling \
             .kicad_dru custom rules file. When updating constraints (min_clearance or \
             min_trace_width provided), a missing, empty, or whitespace-only rules file starts \
             with (version 1), and the tool refuses without writing if the existing file has an \
             unclosed string or unbalanced parentheses (malformed_file), if the built-in KiCad 10 \
             rule check reports any fault in the resulting file (plan_blocked; kicad-cli is not \
             run, so text variables are refused and runtime property names are not checked), or if \
             an existing .kicad_pcb cannot be read or parsed for layer names. A line_width \
             constraint, which KiCad 11 reads and KiCad 10 does not, is no fault; net chain \
             constraints, microvia_stack_depth and hole_aspect_ratio are faults if the board \
             exists and KiCad 11 did not save it.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "layer": { "type": "string", "description": "Layer name (e.g. 'F.Cu', 'B.Cu')" },
                    "min_clearance": { "type": "number", "description": "Minimum clearance for this layer in mm" },
                    "min_trace_width": { "type": "number", "description": "Minimum trace width for this layer in mm" }
                },
                "required": ["board", "layer"]
            }),
            |args, ctx| async move { handle_set_layer_constraints(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly),
    ]
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

async fn handle_run_drc(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    super::drc::serve(ctx, args, super::drc::DrcPresentation::RuleSummary).await
}

// ─── Design rules helpers ────────────────────────────────────────────────────

fn sibling_project_path(board: &Path) -> PathBuf {
    board.with_extension("kicad_pro")
}

pub(super) fn sibling_custom_rules_path(board: &Path) -> PathBuf {
    board.with_extension("kicad_dru")
}

fn project_rules_mut(
    project: &mut serde_json::Value,
) -> anyhow::Result<&mut serde_json::Map<String, serde_json::Value>> {
    let project = project
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("KiCAD project root must be a JSON object"))?;
    let board = project
        .entry("board")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("KiCAD project 'board' must be a JSON object"))?;
    let design_settings = board
        .entry("design_settings")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| {
            anyhow::anyhow!("KiCAD project 'board.design_settings' must be a JSON object")
        })?;
    design_settings
        .entry("rules")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| {
            anyhow::anyhow!("KiCAD project 'board.design_settings.rules' must be a JSON object")
        })
}

fn project_rule_value(project: &serde_json::Value, key: &str) -> Option<f64> {
    project["board"]["design_settings"]["rules"][key].as_f64()
}

/// The board's minimum track width in mm, from the sibling `.kicad_pro`: KiCad
/// 10 keeps it there and writes no board-wide minimum into the `.kicad_pcb`.
/// The error says why it could not be read.
pub fn project_min_track_width(board: &Path) -> Result<f64, String> {
    let path = sibling_project_path(board);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("{} could not be read: {error}", path.display()))?;
    let project: Value = serde_json::from_str(&text)
        .map_err(|error| format!("{} is not valid JSON: {error}", path.display()))?;
    project_rule_value(&project, "min_track_width").ok_or_else(|| {
        format!(
            "{} has no numeric board.design_settings.rules.min_track_width",
            path.display()
        )
    })
}

/// A board-wide minimum in `board.design_settings.rules`.
struct DesignRule {
    /// The tool argument and response key.
    arg: &'static str,
    /// The `.kicad_pro` key in KiCad 10; [`DesignRule::key_in`] gives a
    /// project's own.
    key: &'static str,
    /// The range KiCad 10.0.6 loads, in mm. KiCad replaces a value outside
    /// it with its default when it opens the project.
    range_mm: Option<(f64, f64)>,
}

impl DesignRule {
    /// The key the KiCad that wrote `project` reads this rule from.
    fn key_in(&self, project: &Value) -> &'static str {
        if self.key == "min_text_thickness" && super::drc_severity::has_line_width_names(project) {
            "min_silk_line_width"
        } else {
            self.key
        }
    }

    /// The key name reported in `changed` for live KiCad 11 updates.
    fn live_key(&self) -> &'static str {
        if self.key == "min_text_thickness" {
            "min_silk_line_width"
        } else {
            self.key
        }
    }
}

fn constraint_slot<'a>(
    constraints: &'a mut copperpour_ipc::proto::kiapi::board::MinimumConstraints,
    rule: &DesignRule,
) -> &'a mut Option<copperpour_ipc::proto::kiapi::common::types::Distance> {
    match rule.arg {
        "min_clearance" => &mut constraints.min_clearance,
        "min_trace_width" => &mut constraints.min_track_width,
        "min_via_drill" => &mut constraints.min_through_drill,
        "min_via_size" => &mut constraints.min_via_size,
        "min_hole_to_hole" => &mut constraints.hole_to_hole_min,
        "min_via_annular_width" => &mut constraints.min_via_annular_width,
        "min_hole_clearance" => &mut constraints.hole_clearance,
        "min_copper_edge_clearance" => &mut constraints.copper_edge_clearance,
        "min_text_height" => &mut constraints.min_silk_text_height,
        "min_text_thickness" => &mut constraints.min_silk_text_thickness,
        other => unreachable!("unmapped design rule '{other}'"),
    }
}

fn constraint_nm(
    constraints: &copperpour_ipc::proto::kiapi::board::MinimumConstraints,
    rule: &DesignRule,
) -> Option<i64> {
    match rule.arg {
        "min_clearance" => constraints.min_clearance.as_ref(),
        "min_trace_width" => constraints.min_track_width.as_ref(),
        "min_via_drill" => constraints.min_through_drill.as_ref(),
        "min_via_size" => constraints.min_via_size.as_ref(),
        "min_hole_to_hole" => constraints.hole_to_hole_min.as_ref(),
        "min_via_annular_width" => constraints.min_via_annular_width.as_ref(),
        "min_hole_clearance" => constraints.hole_clearance.as_ref(),
        "min_copper_edge_clearance" => constraints.copper_edge_clearance.as_ref(),
        "min_text_height" => constraints.min_silk_text_height.as_ref(),
        "min_text_thickness" => constraints.min_silk_text_thickness.as_ref(),
        other => unreachable!("unmapped design rule '{other}'"),
    }
    .map(|distance| distance.value_nm)
}

/// The requested live rules that `constraints` does not hold at the requested
/// value in nanometres.
fn live_rules_not_holding(
    constraints: &copperpour_ipc::proto::kiapi::board::MinimumConstraints,
    requested: &[(&DesignRule, f64)],
) -> Vec<&'static str> {
    use copperpour_ipc::builders::mm_to_nm;
    requested
        .iter()
        .filter(|(rule, value)| constraint_nm(constraints, rule) != Some(mm_to_nm(*value)))
        .map(|(rule, _)| rule.live_key())
        .collect()
}

enum SetDesignRulesIpcOutcome {
    Applied {
        changed: Vec<String>,
        constraints: Box<copperpour_ipc::proto::kiapi::board::MinimumConstraints>,
        written: bool,
        severity_loss: Option<String>,
    },
    Unsupported,
    Malformed(&'static str),
    RejectedByKiCad(String),
    Uncertain {
        /// Whether KiCad answered `SetBoardDesignRules` with the new rules.
        accepted: bool,
        reason: String,
        severity_loss: Option<String>,
    },
}

/// What `SetBoardDesignRules` does to the severity of a check KiCad's API has
/// no name for. KiCad sends it as `DRCET_UNKNOWN`, files the echo under code 0
/// and then uses `error` for the check, so only `error` survives. The readback
/// gives the code 0 entry, which looks like the old one.
fn unnamed_severity_loss(
    severities: &[copperpour_ipc::proto::kiapi::board::DrcSeveritySetting],
) -> Option<String> {
    use copperpour_ipc::proto::kiapi::{board::DrcErrorType, common::types::RuleSeverity};
    severities
        .iter()
        .any(|setting| {
            setting.rule_type == DrcErrorType::DrcetUnknown as i32
                && setting.severity != RuleSeverity::RsError as i32
        })
        .then(|| {
            "KiCad's API has no name for a DRC check whose severity was not 'error' \
             (via_stitch_overlap in KiCad 11.0.0-rc1), and this edit resets that check to \
             'error' on the live board. Set it again in KiCad's Board Setup, or save the board \
             and reopen it to load the severity kept in the project file."
                .to_string()
        })
}

/// A function rather than a `const`, so the schema-usage test sees the
/// handler read each argument.
fn design_rules() -> &'static [DesignRule] {
    &[
        DesignRule {
            arg: "min_clearance",
            key: "min_clearance",
            range_mm: Some((0.0, 25.0)),
        },
        DesignRule {
            arg: "min_trace_width",
            key: "min_track_width",
            range_mm: Some((0.0, 25.0)),
        },
        DesignRule {
            arg: "min_via_drill",
            key: "min_through_hole_diameter",
            range_mm: Some((0.0, 25.0)),
        },
        DesignRule {
            arg: "min_via_size",
            key: "min_via_diameter",
            range_mm: Some((0.0, 25.0)),
        },
        DesignRule {
            arg: "min_hole_to_hole",
            key: "min_hole_to_hole",
            range_mm: Some((0.0, 10.0)),
        },
        DesignRule {
            arg: "min_via_annular_width",
            key: "min_via_annular_width",
            range_mm: Some((0.0, 25.0)),
        },
        DesignRule {
            arg: "min_hole_clearance",
            key: "min_hole_clearance",
            range_mm: Some((0.0, 100.0)),
        },
        DesignRule {
            arg: "min_copper_edge_clearance",
            key: "min_copper_edge_clearance",
            range_mm: Some((-0.01, 25.0)),
        },
        DesignRule {
            arg: "min_text_height",
            key: "min_text_height",
            range_mm: Some((0.0, 100.0)),
        },
        DesignRule {
            arg: "min_text_thickness",
            key: "min_text_thickness",
            range_mm: Some((0.0, 25.0)),
        },
    ]
}

/// The rule's value in mm, if given. `min_via_drill` can also be given under
/// KiCad's name for it, but not with two different values.
fn design_rule_arg(args: &Value, rule: &DesignRule) -> Result<Option<f64>, CallToolResult> {
    let value = design_rule_value(args, rule, rule.arg)?;
    if rule.arg != "min_via_drill" {
        return Ok(value);
    }
    let kicad_name = "min_through_hole_diameter";
    match (value, design_rule_value(args, rule, kicad_name)?) {
        (Some(value), Some(other)) if value != other => Err(crate::tools::invalid_arg(
            kicad_name,
            format!(
                "sets the same rule as min_via_drill, but the values differ ({other} and \
                 {value} mm); give one of them"
            ),
        )),
        (value, other) => Ok(value.or(other)),
    }
}

/// The value in mm of the argument `arg`, if given. A present value that is
/// not a number, or lies outside KiCad's range, is refused rather than skipped.
fn design_rule_value(
    args: &Value,
    rule: &DesignRule,
    arg: &str,
) -> Result<Option<f64>, CallToolResult> {
    let value = match &args[arg] {
        Value::Null => return Ok(None),
        value => value
            .as_f64()
            .ok_or_else(|| crate::tools::invalid_arg(arg, "must be a number in mm"))?,
    };
    match rule.range_mm {
        Some((min, max)) if !(min..=max).contains(&value) => Err(crate::tools::invalid_arg(
            arg,
            format!(
                "must be between {min} and {max} mm, got {value}; KiCad replaces a value \
                 outside that range with its default"
            ),
        )),
        _ => Ok(Some(value)),
    }
}

/// Whether the project holds the rule at `value`, compared in nm as KiCad
/// stores it, so a float that does not round-trip through JSON still matches.
fn rule_holds(project: &Value, rule: &DesignRule, value: f64) -> bool {
    let nm = |mm: f64| (mm * 1e6).round();
    project_rule_value(project, rule.key_in(project)).is_some_and(|stored| nm(stored) == nm(value))
}

/// A malformed `.kicad_dru` refuses the edit before anything is written.
fn malformed_rules_file(rules_path: &Path, reason: String) -> CallToolResult {
    let message = format!(
        "Refusing to set layer constraints: {reason}. \
         The custom rules file was not modified."
    );
    CallToolResult::error_kind(
        ToolErrorKind::MalformedFile {
            path: rules_path.display().to_string(),
            reason,
        },
        message,
    )
}

fn named_rule_range(content: &str, name: &str) -> Result<Option<(usize, usize)>, String> {
    use copperpour_tool_api::tools::dru_rules::{Tok, lex, line_of};

    let tokens = lex(content)
        .map_err(|(offset, fault)| format!("line {}: {fault}", line_of(content, offset)))?;
    // Parentheses must balance over the whole file: a stray `(` ahead of a
    // rule would otherwise read as "no such rule" and append a duplicate.
    let mut open_stack: Vec<usize> = Vec::new();
    for token in &tokens {
        if matches!(token.tok, Tok::Open) {
            open_stack.push(token.start);
        } else if matches!(token.tok, Tok::Close) && open_stack.pop().is_none() {
            return Err(format!(
                "line {}: ')' has no matching '('",
                line_of(content, token.start)
            ));
        }
    }
    if let Some(start) = open_stack.first() {
        return Err(format!(
            "line {}: '(' is never closed",
            line_of(content, *start)
        ));
    }
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match &token.tok {
            Tok::Open => {
                if depth == 0
                    && matches!(
                        tokens.get(index + 1).map(|t| &t.tok),
                        Some(Tok::Bare(keyword)) if keyword == "rule"
                    )
                    && matches!(
                        tokens.get(index + 2).map(|t| &t.tok),
                        Some(Tok::Quoted(found) | Tok::Bare(found)) if found == name
                    )
                {
                    let mut rule_depth = 0usize;
                    for candidate in &tokens[index..] {
                        match candidate.tok {
                            Tok::Open => rule_depth += 1,
                            Tok::Close => {
                                rule_depth -= 1;
                                if rule_depth == 0 {
                                    return Ok(Some((token.start, candidate.end)));
                                }
                            }
                            _ => {}
                        }
                    }
                    return Err(format!(
                        "the rule \"{name}\" opened at line {} is never closed",
                        line_of(content, token.start)
                    ));
                }
                depth += 1;
            }
            Tok::Close => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(None)
}

fn upsert_layer_rule(
    content: &str,
    name: &str,
    legacy_name: &str,
    rule: &str,
) -> Result<String, String> {
    let range = match named_rule_range(content, name)? {
        Some(range) => Some(range),
        None => named_rule_range(content, legacy_name)?,
    };
    // In the rules file's line ending, as `set_custom_rule` writes (#1513).
    let rule = super::custom_rules::as_written_into_rules(rule, content);
    if let Some((start, end)) = range {
        return Ok(format!("{}{}{}", &content[..start], rule, &content[end..]));
    }

    let mut result = content.trim_end().to_string();
    result.push_str(&super::custom_rules::as_written_into_rules(
        &format!("\n\n{rule}\n"),
        content,
    ));
    Ok(result)
}

fn layer_rule(name: &str, constraint: &str, value: f64, layer: &str) -> String {
    format!("(rule \"{name}\"\n  (constraint {constraint} (min {value}mm))\n  (layer \"{layer}\"))")
}

async fn handle_set_design_rules(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    use copperpour_ipc::builders::{mm_to_nm, nm_to_mm};
    use copperpour_ipc::client::{ApiStatusError, is_explicit_refusal};
    use copperpour_ipc::proto::kiapi::board::BoardDesignRules;
    use copperpour_ipc::proto::kiapi::common::types::Distance;

    let board = get_path(args, "board")?;
    let mut requested = Vec::new();
    for rule in design_rules() {
        match design_rule_arg(args, rule) {
            Ok(Some(value)) => requested.push((rule, value)),
            Ok(None) => {}
            Err(refusal) => return Ok(refusal),
        }
    }
    let project_path = sibling_project_path(&board);

    // On KiCad 11, update live design rules over IPC without touching the
    // project file; on KiCad 10 (AS_UNHANDLED/AS_UNIMPLEMENTED), refuse with
    // conflict because pcbnew overwrites .kicad_pro when it saves (#1896).
    let ipc_requested = requested.clone();
    let write = crate::tools::pcb_board::attempt_ipc_write_or_file(
        ctx,
        &board,
        "design rule",
        |refusal| {
            crate::tools::pcb_board::preflight_refusal_kind("set_design_rules", refusal, |_, f| {
                f.to_string()
            })
        },
        move |client, document| {
            // The write carries every constraint, so a second call must read
            // the first one's change or it would undo it. KiCad has no
            // conditional form of the command, so an edit made in KiCad between
            // the read and the write stays possible.
            client.run_exclusive("SetBoardDesignRules", |client| {
                let current = match client.get_board_design_rules_in(document.clone()) {
                    Ok(rules) => rules,
                    Err(error)
                        if ApiStatusError::from_error(&error)
                            .is_some_and(ApiStatusError::is_unsupported) =>
                    {
                        return Ok(SetDesignRulesIpcOutcome::Unsupported);
                    }
                    Err(error) => return Err(error),
                };
                let Some(mut constraints) = current.constraints else {
                    return Ok(SetDesignRulesIpcOutcome::Malformed(
                        "KiCad's GetBoardDesignRules reply holds no constraints",
                    ));
                };
                let mut changed = Vec::new();
                for &(rule, value) in &ipc_requested {
                    let target_nm = mm_to_nm(value);
                    let slot = constraint_slot(&mut constraints, rule);
                    if slot.as_ref().map(|distance| distance.value_nm) != Some(target_nm) {
                        *slot = Some(Distance {
                            value_nm: target_nm,
                        });
                        let mm = nm_to_mm(target_nm);
                        changed.push(format!("{} = {mm}", rule.live_key()));
                    }
                }
                if changed.is_empty() {
                    return Ok(SetDesignRulesIpcOutcome::Applied {
                        changed,
                        constraints: Box::new(constraints),
                        written: false,
                        severity_loss: None,
                    });
                }
                let severity_loss = unnamed_severity_loss(&current.severities);
                // SetBoardDesignRules leaves optional sub-messages untouched when
                // None, but clears and replaces severities and exclusions. An echoed
                // severity is kept unless `unnamed_severity_loss` reports it.
                let update = BoardDesignRules {
                    constraints: Some(constraints),
                    predefined_sizes: None,
                    solder_mask_paste: None,
                    teardrops: None,
                    via_protection: None,
                    severities: current.severities,
                    exclusions: current.exclusions,
                };
                if let Err(error) = client.set_board_design_rules_in(document.clone(), update) {
                    if let Some(status) = ApiStatusError::from_error(&error) {
                        if status.is_unsupported() {
                            return Ok(SetDesignRulesIpcOutcome::Unsupported);
                        }
                        if is_explicit_refusal(&status.code_name) {
                            return Ok(SetDesignRulesIpcOutcome::RejectedByKiCad(format!(
                                "KiCad refused {}: {}",
                                status.command,
                                status.message.trim_end_matches('.')
                            )));
                        }
                        if crate::tools::pcb_board::UNREADY_STATUSES
                            .contains(&status.code_name.as_str())
                        {
                            return Err(error);
                        }
                    }
                    // Any other error (AS_OK with missing/empty payload, AS_TIMEOUT,
                    // AS_UNKNOWN, or lost reply) leaves the live board outcome uncertain.
                    return Ok(SetDesignRulesIpcOutcome::Uncertain {
                        accepted: false,
                        reason: format!("KiCad did not confirm SetBoardDesignRules: {error:#}"),
                        severity_loss,
                    });
                }
                let after = match client.get_board_design_rules_in(document) {
                    Ok(rules) => rules,
                    Err(error) => {
                        return Ok(SetDesignRulesIpcOutcome::Uncertain {
                            accepted: true,
                            reason: format!(
                                "the live design rules could not be read back: {error:#}"
                            ),
                            severity_loss,
                        });
                    }
                };
                let Some(after_constraints) = after.constraints else {
                    return Ok(SetDesignRulesIpcOutcome::Uncertain {
                        accepted: true,
                        reason: "KiCad's readback held no constraints".to_string(),
                        severity_loss,
                    });
                };
                let missing = live_rules_not_holding(&after_constraints, &ipc_requested);
                if !missing.is_empty() {
                    return Ok(SetDesignRulesIpcOutcome::Uncertain {
                        accepted: true,
                        reason: format!(
                            "the live design rules read back without {}",
                            missing.join(", ")
                        ),
                        severity_loss,
                    });
                }
                Ok(SetDesignRulesIpcOutcome::Applied {
                    changed,
                    constraints: Box::new(after_constraints),
                    written: true,
                    severity_loss,
                })
            })
        },
    )
    .await?;

    let fallback = match write {
        crate::tools::pcb_board::BoardWrite::Ipc(SetDesignRulesIpcOutcome::Applied {
            changed,
            constraints,
            written,
            severity_loss,
        }) => {
            let note = if written {
                "KiCad holds the design rules in memory. The PCB Editor writes them to the \
                 project file when it saves the board; kicad-cli api-server 11.0.0-rc1 does not. \
                 After saving, check with get_design_rules(board_source='saved'), which reads \
                 that file, before closing the board."
            } else {
                "KiCad already holds the requested design rules; nothing was sent."
            };
            let mut body = json!({
                "success": true,
                "project": project_path,
                "changed": changed,
                "rules": live_design_rules_json(&constraints),
                "source": "ipc",
                "saved": false,
                "note": note
            });
            if let Some(loss) = severity_loss {
                body["warnings"] = json!([loss]);
            }
            return Ok(CallToolResult::text(body.to_string()));
        }
        crate::tools::pcb_board::BoardWrite::Ipc(SetDesignRulesIpcOutcome::Unsupported) => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::Conflict {
                    paths: vec![board.display().to_string()],
                },
                "KiCAD currently holds this board open, and the running KiCAD does not support \
                 editing design rules over its API (which requires KiCad 11); a design rule \
                 written to the project file would be discarded by KiCAD's next save. Close the \
                 board in KiCAD (or make the edit there) and retry.",
            ));
        }
        crate::tools::pcb_board::BoardWrite::Ipc(SetDesignRulesIpcOutcome::Malformed(message)) => {
            return Ok(crate::tools::malformed_reply_result(message));
        }
        crate::tools::pcb_board::BoardWrite::Ipc(SetDesignRulesIpcOutcome::RejectedByKiCad(
            reason,
        )) => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::PlanBlocked {
                    operation: "set_design_rules".to_string(),
                    reasons: vec![reason.clone()],
                },
                format!(
                    "The design rule was not written: {reason}. Neither the live board nor the \
                     project file was modified."
                ),
            ));
        }
        crate::tools::pcb_board::BoardWrite::Ipc(SetDesignRulesIpcOutcome::Uncertain {
            accepted,
            reason,
            severity_loss,
        }) => {
            let outcome = if accepted {
                format!("KiCad accepted the design rule change, but {reason}.")
            } else {
                format!("The design rule change may or may not have been applied: {reason}.")
            };
            let loss = severity_loss
                .map(|loss| format!(" If it was applied: {loss}"))
                .unwrap_or_default();
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MutationOutcomeUncertain {
                    operation: "set_design_rules".to_string(),
                    path: project_path.display().to_string(),
                    reason: reason.clone(),
                },
                format!(
                    "{outcome} Inspect the rules in KiCad's Board Setup or with \
                     get_design_rules(board_source='live') before retrying.{loss}"
                ),
            ));
        }
        crate::tools::pcb_board::BoardWrite::Refused(refusal) => return Ok(refusal),
        crate::tools::pcb_board::BoardWrite::File(fallback) => fallback,
    };

    // Eeschema rewrites the project file on save too, and holds no board (#804).
    if let Some(refusal) =
        crate::tools::pcb_board::refuse_if_project_locked_by_kicad(&project_path, "design rule")
    {
        return Ok(refusal);
    }
    let project_content = tokio::fs::read_to_string(&project_path).await?;
    let mut project: serde_json::Value = serde_json::from_str(&project_content)?;

    let mut changed = Vec::new();
    for &(rule, value) in &requested {
        let key = rule.key_in(&project);
        if !rule_holds(&project, rule, value) {
            project_rules_mut(&mut project)?.insert(key.to_string(), json!(value));
            changed.push(format!("{key} = {value}"));
        }
        // Also for a value the file already holds: without a version KiCad 11
        // does not read it.
        if key == "min_text_thickness"
            && super::drc_severity::record_schema_for_old_names(&mut project)
        {
            changed.push("meta.version = 2".to_string());
        }
    }

    if !changed.is_empty() {
        if let Some(refusal) = crate::tools::pcb_board::write_project_if_unchanged(
            &project_path,
            "set_design_rules",
            &project_content,
            &project,
        )? {
            return Ok(refusal);
        }
        // The file is replaced from here on, so a failed re-read is uncertain.
        let reread = tokio::fs::read_to_string(&project_path)
            .await
            .map_err(anyhow::Error::from)
            .and_then(|text| Ok(serde_json::from_str(&text)?));
        project = match reread {
            Ok(project) => project,
            Err(error) => {
                return Ok(crate::tools::file_outcome_uncertain(
                    &project_path,
                    "set_design_rules",
                    format!("the project could not be re-read: {error}"),
                ));
            }
        };
        let missing = rules_not_holding(&project, &requested);
        if !missing.is_empty() {
            return Ok(crate::tools::file_outcome_uncertain(
                &project_path,
                "set_design_rules",
                format!("the re-read project does not hold {}", missing.join(", ")),
            ));
        }
    }

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "success": true,
            "project": project_path,
            "changed": changed,
            "rules": design_rules_json(&project),
            "source": "file",
            "saved": true,
            "fallback_reason": fallback.evidence()
        }))
        .unwrap(),
    ))
}

/// The requested rules the project does not hold at the requested value.
fn rules_not_holding(project: &Value, requested: &[(&DesignRule, f64)]) -> Vec<&'static str> {
    requested
        .iter()
        .filter(|(rule, value)| !rule_holds(project, rule, *value))
        .map(|(rule, _)| rule.key_in(project))
        .collect()
}

fn design_rules_json(project: &Value) -> Value {
    design_rules()
        .iter()
        .map(|rule| {
            (
                rule.arg.to_string(),
                json!(project_rule_value(project, rule.key_in(project))),
            )
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

enum LiveDesignRules {
    Rules(Box<copperpour_ipc::proto::kiapi::board::BoardDesignRules>),
    Unsupported { kicad_version: Option<String> },
}

fn live_design_rules_json(
    constraints: &copperpour_ipc::proto::kiapi::board::MinimumConstraints,
) -> Value {
    use copperpour_ipc::builders::nm_to_mm;
    let mm = |d: &Option<copperpour_ipc::proto::kiapi::common::types::Distance>| {
        d.as_ref().map(|d| nm_to_mm(d.value_nm))
    };
    json!({
        "min_clearance": mm(&constraints.min_clearance),
        "min_trace_width": mm(&constraints.min_track_width),
        "min_via_drill": mm(&constraints.min_through_drill),
        "min_via_size": mm(&constraints.min_via_size),
        "min_hole_to_hole": mm(&constraints.hole_to_hole_min),
        "min_via_annular_width": mm(&constraints.min_via_annular_width),
        "min_hole_clearance": mm(&constraints.hole_clearance),
        "min_copper_edge_clearance": mm(&constraints.copper_edge_clearance),
        "min_text_height": mm(&constraints.min_silk_text_height),
        "min_text_thickness": mm(&constraints.min_silk_text_thickness),
    })
}

async fn handle_get_design_rules(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    use super::board_source::{self, BoardRead, BoardSource};
    use copperpour_ipc::client::ApiStatusError;

    let board = get_path(args, "board")?;
    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };
    let project_path = sibling_project_path(&board);

    let observation =
        board_source::read_board(ctx, &board, source, "design rules", |client, document| {
            match client.get_board_design_rules_in(document) {
                Ok(rules) => Ok(LiveDesignRules::Rules(Box::new(rules))),
                Err(error)
                    if ApiStatusError::from_error(&error)
                        .is_some_and(ApiStatusError::is_unsupported) =>
                {
                    Ok(LiveDesignRules::Unsupported {
                        kicad_version: client.get_kicad_version().ok().map(|v| v.full_version),
                    })
                }
                Err(error) => Err(error),
            }
        })
        .await?;

    let evidence = match observation {
        BoardRead::Refused(refusal) => return Ok(refusal),
        BoardRead::Live(LiveDesignRules::Rules(rules)) => {
            let Some(constraints) = rules.constraints else {
                return Ok(crate::tools::malformed_reply_result(
                    "KiCad's GetBoardDesignRules reply holds no constraints",
                ));
            };
            let mut body = json!({
                "board": board.to_str().unwrap_or(""),
                "project": project_path.to_str().unwrap_or(""),
                "rules": live_design_rules_json(&constraints)
            });
            board_source::provenance(
                &mut body,
                json!({ "rules": board_source::FROM_IPC }),
                board_source::live_evidence(),
            );
            return Ok(CallToolResult::text(serde_json::to_string(&body).unwrap()));
        }
        BoardRead::Live(LiveDesignRules::Unsupported { kicad_version }) => {
            if source == BoardSource::Live {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::UnsupportedCapability {
                        capability: "live_design_rules".into(),
                        kicad_version,
                    },
                    "The running KiCad cannot read design rules over its API, which needs KiCad \
                     11. Pass board_source='saved' to inspect the saved project file instead.",
                ));
            }
            board_source::unsupported_live_evidence(
                board_source::FROM_PROJECT_FILE,
                "The running KiCad does not support GetBoardDesignRules (requires KiCad 11), so \
                 the saved .kicad_pro file was read instead; unsaved editor changes are excluded.",
            )
        }
        BoardRead::Saved(why) => why.project_evidence(&board),
    };

    let content = tokio::fs::read_to_string(&project_path).await?;
    let project: serde_json::Value = serde_json::from_str(&content)?;

    let mut body = json!({
        "board": board.to_str().unwrap_or(""),
        "project": project_path.to_str().unwrap_or(""),
        "rules": design_rules_json(&project)
    });
    board_source::provenance(
        &mut body,
        json!({ "rules": board_source::FROM_PROJECT_FILE }),
        evidence,
    );
    Ok(CallToolResult::text(serde_json::to_string(&body).unwrap()))
}

// ─── Pre-defined sizes (Board Setup → Design Rules → Pre-defined Sizes) ───────
//
// KiCad stores the router palette in board.design_settings.track_widths /
// via_dimensions. A leading 0 (track) or {diameter:0, drill:0} (via) is the
// "use netclass values" sentinel the dropdown always shows first. These lists
// are not DRC floors and are not netclass widths.

pub(super) fn project_design_settings_mut(
    project: &mut Value,
) -> anyhow::Result<&mut serde_json::Map<String, Value>> {
    let project = project
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("KiCAD project root must be a JSON object"))?;
    let board = project
        .entry("board")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("KiCAD project 'board' must be a JSON object"))?;
    board
        .entry("design_settings")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| {
            anyhow::anyhow!("KiCAD project 'board.design_settings' must be a JSON object")
        })
}

/// The project's path, the text read, and that text parsed.
fn load_sibling_project(
    board: &Path,
) -> anyhow::Result<Result<(PathBuf, String, Value), CallToolResult>> {
    let project_path = sibling_project_path(board);
    if !project_path.exists() {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&project_path),
            format!(
                "No project file at {} — Pre-defined Sizes live in the .kicad_pro, \
                 and a list written anywhere else is never read. Create the project \
                 (KiCad: File > Save a Copy, or place the board inside a project) and retry.",
                project_path.display()
            ),
        )));
    }
    let text = std::fs::read_to_string(&project_path)?;
    let settings: Value = serde_json::from_str(&text)
        .map_err(|e| anyhow::anyhow!("{} is not valid JSON: {e}", project_path.display()))?;
    Ok(Ok((project_path, text, settings)))
}

fn finite_positive(value: f64, field: &str) -> Result<f64, CallToolResult> {
    if value > 0.0 {
        Ok(value)
    } else {
        Err(invalid_arg(
            field,
            format!("must be a finite number greater than 0 mm, got {value}"),
        ))
    }
}

/// Palette track widths, with the 0 mm netclass sentinel always first.
/// Caller zeros are dropped rather than duplicated.
fn parse_track_widths(raw: &[Value]) -> Result<Vec<Value>, CallToolResult> {
    let mut out = vec![json!(0.0)];
    for (i, item) in raw.iter().enumerate() {
        let width = item
            .as_f64()
            .ok_or_else(|| invalid_arg(&format!("track_widths[{i}]"), "missing or not a number"))?;
        if width == 0.0 {
            continue;
        }
        let width = finite_positive(width, &format!("track_widths[{i}]"))?;
        let encoded = json!(width);
        if !out.contains(&encoded) {
            out.push(encoded);
        }
    }
    Ok(out)
}

/// Palette vias, with the 0/0 netclass sentinel always first.
fn parse_via_dimensions(raw: &[Value]) -> Result<Vec<Value>, CallToolResult> {
    let mut out = vec![json!({ "diameter": 0.0, "drill": 0.0 })];
    for (i, item) in raw.iter().enumerate() {
        let obj = item.as_object().ok_or_else(|| {
            invalid_arg(&format!("via_dimensions[{i}]"), "missing or not an object")
        })?;
        let diameter = obj.get("diameter").and_then(Value::as_f64).ok_or_else(|| {
            invalid_arg(
                &format!("via_dimensions[{i}].diameter"),
                "missing or not a number",
            )
        })?;
        let drill = obj.get("drill").and_then(Value::as_f64).ok_or_else(|| {
            invalid_arg(
                &format!("via_dimensions[{i}].drill"),
                "missing or not a number",
            )
        })?;
        if diameter == 0.0 && drill == 0.0 {
            continue;
        }
        let diameter = finite_positive(diameter, &format!("via_dimensions[{i}].diameter"))?;
        let drill = finite_positive(drill, &format!("via_dimensions[{i}].drill"))?;
        if diameter <= drill {
            return Err(invalid_arg(
                &format!("via_dimensions[{i}]"),
                format!("diameter ({diameter} mm) must be greater than drill ({drill} mm)"),
            ));
        }
        let encoded = json!({ "diameter": diameter, "drill": drill });
        if !out.contains(&encoded) {
            out.push(encoded);
        }
    }
    Ok(out)
}

fn current_predefined_sizes(project: &Value) -> (Value, Value) {
    let settings = &project["board"]["design_settings"];
    let track_widths = settings["track_widths"].clone();
    let via_dimensions = settings["via_dimensions"].clone();
    (
        if track_widths.is_array() {
            track_widths
        } else {
            json!([0.0])
        },
        if via_dimensions.is_array() {
            via_dimensions
        } else {
            json!([{ "diameter": 0.0, "drill": 0.0 }])
        },
    )
}

async fn handle_set_predefined_sizes(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let tracks_arg = match args.get("track_widths") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => match parse_track_widths(items) {
            Ok(v) => Some(v),
            Err(e) => return Ok(e),
        },
        Some(_) => return Ok(invalid_arg("track_widths", "missing or not an array")),
    };
    let vias_arg = match args.get("via_dimensions") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => match parse_via_dimensions(items) {
            Ok(v) => Some(v),
            Err(e) => return Ok(e),
        },
        Some(_) => return Ok(invalid_arg("via_dimensions", "missing or not an array")),
    };
    if tracks_arg.is_none() && vias_arg.is_none() {
        return Ok(invalid_arg(
            "track_widths",
            "name at least one of track_widths, via_dimensions",
        ));
    }

    if let Some(refusal) = crate::tools::pcb_board::refuse_if_board_open_in_kicad(
        ctx,
        &board,
        "Pre-defined Sizes list",
    )
    .await?
    {
        return Ok(refusal);
    }
    if let Some(refusal) = crate::tools::pcb_board::refuse_if_project_locked_by_kicad(
        &sibling_project_path(&board),
        "Pre-defined Sizes list",
    ) {
        return Ok(refusal);
    }

    let (project_path, project_text, mut project) = match load_sibling_project(&board)? {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };

    let (mut track_widths, mut via_dimensions) = current_predefined_sizes(&project);
    let mut changed_fields = Vec::new();
    if let Some(next) = tracks_arg {
        let next = Value::Array(next);
        if next != track_widths {
            changed_fields.push("track_widths");
            track_widths = next;
        }
    }
    if let Some(next) = vias_arg {
        let next = Value::Array(next);
        if next != via_dimensions {
            changed_fields.push("via_dimensions");
            via_dimensions = next;
        }
    }

    if !changed_fields.is_empty() {
        let settings = project_design_settings_mut(&mut project)?;
        settings.insert("track_widths".into(), track_widths.clone());
        settings.insert("via_dimensions".into(), via_dimensions.clone());
        if let Some(refusal) = crate::tools::pcb_board::write_project_if_unchanged(
            &project_path,
            "set_predefined_sizes",
            &project_text,
            &project,
        )? {
            return Ok(refusal);
        }
    }

    Ok(CallToolResult::json(&json!({
        "success": true,
        "project": project_path,
        "changed": changed_fields,
        "track_widths": track_widths,
        "via_dimensions": via_dimensions,
        "note": "Pre-defined Sizes live in the project file and fill the Track/Via dropdowns. \
                 They are not DRC limits. KiCad reads the change on next project open."
    })))
}

async fn handle_get_predefined_sizes(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let (project_path, _, project) = match load_sibling_project(&board)? {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let (track_widths, via_dimensions) = current_predefined_sizes(&project);
    let mut body = json!({
        "project": project_path,
        "track_widths": track_widths,
        "via_dimensions": via_dimensions
    });
    super::board_source::provenance(
        &mut body,
        json!({
            "track_widths": super::board_source::FROM_PROJECT_FILE,
            "via_dimensions": super::board_source::FROM_PROJECT_FILE,
        }),
        super::board_source::saved_project_evidence(ctx, &board),
    );
    Ok(CallToolResult::json(&body))
}

// ─── KiCAD UI management ──────────────────────────────────────────────────────

const KICAD_GUI_PROCESS_NAMES: &[&str] = &["kicad", "pcbnew", "eeschema"];

fn is_kicad_process_name(name: &str) -> bool {
    let file_name = std::path::Path::new(name.trim_matches('"'))
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(name)
        .to_ascii_lowercase();
    let stem = file_name.strip_suffix(".exe").unwrap_or(&file_name);
    KICAD_GUI_PROCESS_NAMES.contains(&stem)
}

fn process_list_has_kicad(output: &str) -> bool {
    output.lines().any(|line| {
        line.split_whitespace()
            .next()
            .is_some_and(is_kicad_process_name)
    })
}

/// Check if the KiCad project manager or either standalone editor is running.
fn is_kicad_running() -> bool {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("tasklist")
            .output()
            .ok()
            .map(|output| process_list_has_kicad(&String::from_utf8_lossy(&output.stdout)))
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::process::Command::new("ps")
            .args(["-A", "-o", "comm="])
            .output()
            .ok()
            .map(|output| process_list_has_kicad(&String::from_utf8_lossy(&output.stdout)))
            .unwrap_or(false)
    }
}

fn ui_running(process_detected: bool, ipc_responsive: bool) -> bool {
    process_detected || ipc_responsive
}

fn health_timeout_seconds(args: &serde_json::Value) -> Result<u64, CallToolResult> {
    timeout_seconds(args, 5)
}

/// `timeout_seconds`, 1 to 300, `default` when absent.
fn timeout_seconds(args: &serde_json::Value, default: u64) -> Result<u64, CallToolResult> {
    let timeout = match args.get("timeout_seconds") {
        None | Some(serde_json::Value::Null) => default,
        Some(value) => value.as_u64().ok_or_else(|| {
            CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "timeout_seconds".to_string(),
                    reason: "must be an integer from 1 to 300".to_string(),
                },
                "Argument 'timeout_seconds' must be an integer from 1 to 300",
            )
        })?,
    };
    if !(1..=300).contains(&timeout) {
        return Err(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::InvalidArgument {
                field: "timeout_seconds".to_string(),
                reason: "must be between 1 and 300 seconds".to_string(),
            },
            "Argument 'timeout_seconds' must be between 1 and 300 seconds",
        ));
    }
    Ok(timeout)
}

async fn bounded_health_check<F, T>(
    timeout: std::time::Duration,
    future: F,
) -> Result<T, tokio::time::error::Elapsed>
where
    F: std::future::Future<Output = T>,
{
    tokio::time::timeout(timeout, future).await
}

async fn handle_check_kicad_ui(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let timeout_seconds = match health_timeout_seconds(args) {
        Ok(timeout) => timeout,
        Err(error) => return Ok(error),
    };
    let endpoint = ctx.ipc_endpoint();
    let endpoint_for_check = endpoint.clone();
    let started = std::time::Instant::now();
    let check = async move {
        let process_detected = task::spawn_blocking(is_kicad_running).await?;
        let ipc = task::spawn_blocking(move || endpoint_for_check.client().ping_outcome()).await?;
        Ok::<_, tokio::task::JoinError>((process_detected, ipc))
    };

    match bounded_health_check(std::time::Duration::from_secs(timeout_seconds), check).await {
        Ok(result) => {
            let (process_detected, ipc) = result?;
            let ipc_responsive = ipc.is_responsive();
            Ok(CallToolResult::json(&json!({
                "running": ui_running(process_detected, ipc_responsive),
                "process_detected": process_detected,
                "ipc_responsive": ipc_responsive,
                "ipc_failure": crate::tools::ipc_failure_evidence_for_endpoint(&endpoint, &ipc),
                "timed_out": false,
                "timeout_seconds": timeout_seconds,
                "elapsed_ms": started.elapsed().as_millis() as u64
            })))
        }
        Err(_) => Ok(CallToolResult::json(&json!({
            "running": null,
            "process_detected": null,
            "ipc_responsive": false,
            "ipc_failure": null,
            "timed_out": true,
            "timeout_seconds": timeout_seconds,
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "note": "KiCad health check exceeded the requested timeout"
        }))),
    }
}

/// How often the `wait_ready` loop pings KiCad, watching the process between.
const KICAD_IPC_POLL: std::time::Duration = std::time::Duration::from_millis(500);

/// The `display` argument: an X display name, refused where KiCad does not
/// use X11.
fn launch_display(args: &serde_json::Value) -> Result<Option<String>, CallToolResult> {
    let Some(value) = args.get("display").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let Some(display) = value.as_str() else {
        return Err(invalid_arg("display", "must be a string"));
    };
    if cfg!(any(target_os = "windows", target_os = "macos")) {
        return Err(invalid_arg(
            "display",
            "applies only to X11 desktops (Linux and other Unix); KiCad on Windows and macOS \
             does not use DISPLAY",
        ));
    }
    // Local displays only: a `host:N` display would hand the design, and
    // the editor's input, to another machine.
    let screen = display
        .strip_prefix("unix:")
        .or_else(|| display.strip_prefix(':'))
        .unwrap_or_default();
    let (number, screen) = screen.split_once('.').unwrap_or((screen, "0"));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !(digits(number) && digits(screen)) {
        return Err(invalid_arg(
            "display",
            "must be a local X display such as \":0\" or \":1.0\"",
        ));
    }
    Ok(Some(display.to_string()))
}

fn editor_unavailable(editor: &str, message: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::EditorUnavailable {
            editor: editor.to_string(),
            reason: message.clone(),
        },
        message,
    )
}

async fn handle_launch_kicad_ui(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let wait_ready = args["wait_ready"].as_bool().unwrap_or(true);
    let timeout_secs = args["timeout_seconds"].as_u64().unwrap_or(30);
    let display = match launch_display(args) {
        Ok(display) => display,
        Err(refusal) => return Ok(refusal),
    };
    let binary =
        crate::kicad_install::gui_or_default(&ctx.config.kicad_binary, &ctx.config.kicad_cli);

    let mut cmd = std::process::Command::new(&binary);
    if let Some(project) = args["project"].as_str() {
        cmd.arg(project);
    }
    if let Some(display) = &display {
        // X11 even where GTK would prefer Wayland.
        cmd.env("DISPLAY", display)
            .env("GDK_BACKEND", "x11")
            .env_remove("WAYLAND_DISPLAY");
    }

    let mut kicad = match copperpour_viewer::launch::spawn(
        cmd,
        "KiCAD",
        |line| tracing::warn!(target: "kicad", "{line}"),
    ) {
        Ok(kicad) => kicad,
        Err(e) => {
            return Ok(editor_unavailable(
                "kicad",
                format!("Failed to launch KiCAD ({}): {}", binary, e),
            ));
        }
    };
    // Its exit report then says the display is missing; this adds the remedy.
    kicad.on_no_display(
        "Pass display (for example \":0\") to open KiCad on the desktop's X display.",
    );
    let exited = |message| editor_unavailable("kicad", message);
    // A new KiCad may bind a socket path a dead one used, leaving the candidate
    // set unchanged, so clear any ping backoff for follow-up calls (#32).
    ctx.reset_ipc_probe_backoff();

    if !wait_ready {
        if let Err(message) = kicad.watch(copperpour_viewer::launch::STARTUP_WINDOW).await {
            return Ok(exited(message));
        }
        return Ok(CallToolResult::json(&json!({
            "launched": true,
            "ipc_ready": null
        })));
    }

    // Poll IPC until responsive or timeout. A KiCad that exited will never
    // answer, so its exit ends the wait, even while a ping is in flight.
    // Re-resolve the endpoint on each poll so a server started before KiCad
    // observes the socket created by the process just launched (#32).
    // `kicad.watch(KICAD_IPC_POLL)` already paces this loop at 500 ms, so reset
    // the ping backoff per iteration rather than let it delay a late startup.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        if let Err(message) = kicad.watch(KICAD_IPC_POLL).await {
            return Ok(exited(message));
        }
        ctx.reset_ipc_probe_backoff();
        let endpoint = ctx.ipc_endpoint();
        let ping = task::spawn_blocking(move || endpoint.client().ping_outcome());
        let outcome = tokio::select! {
            outcome = ping => outcome.ok(),
            message = kicad.exited() => return Ok(exited(message)),
        };

        if outcome
            .as_ref()
            .is_some_and(copperpour_ipc::PingOutcome::is_responsive)
        {
            return Ok(CallToolResult::json(&json!({
                "launched": true,
                "ipc_ready": true
            })));
        }
        if std::time::Instant::now() >= deadline {
            // KiCad has been up for the whole timeout, so a modal dialog is
            // the likelier reason it is not ready.
            let note = if outcome
                .as_ref()
                .is_some_and(copperpour_ipc::PingOutcome::kicad_not_ready)
            {
                crate::tools::NOT_READY_NOTE
            } else {
                "KiCAD launched but IPC not yet responsive within timeout"
            };
            return Ok(CallToolResult::json(&json!({
                "launched": true,
                "ipc_ready": false,
                "note": note
            })));
        }
    }
}

/// What one KiCad endpoint said about the board `open_board` asked for.
struct EndpointSeen {
    address: String,
    /// The board is among its open documents, and a read of it succeeded.
    holds_board: bool,
    /// The board is among its open documents.
    listed: bool,
    /// KiCad answered the Ping with `AS_OK`.
    responsive: bool,
    /// KiCad answered the Ping with `AS_NOT_READY`.
    not_ready: bool,
    /// The look ended without KiCad's own answer: a request that timed out,
    /// a reply that did not parse, or a status such as `AS_NOT_READY` to the
    /// Ping.
    unsure: bool,
    /// The look ended before the deadline.
    answered: bool,
    error: Option<String>,
}

impl EndpointSeen {
    fn pending(address: String) -> Self {
        EndpointSeen {
            address,
            holds_board: false,
            listed: false,
            responsive: false,
            not_ready: false,
            unsure: false,
            answered: false,
            error: Some("no answer yet".to_string()),
        }
    }

    /// It may hold the board without having said so: a dialog or a load, a
    /// request unanswered or still running, or the board listed but no read
    /// served, as while KiCad refills zones.
    fn undecided(&self) -> bool {
        self.unsure || !self.answered || (self.listed && !self.holds_board)
    }

    fn report(&self) -> Value {
        json!({
            "ipc_address": copperpour_ipc::redact_endpoint(&self.address),
            "requested_open": self.holds_board,
            "error": self.error,
        })
    }
}

/// Ask the KiCad at `address` for `board` as a board-scoped call does: bind it
/// among the open documents, then read it. A Project Manager answers the Ping
/// and refuses `GetOpenDocuments` as `AS_UNHANDLED`.
fn look_for_board(board: &Path, address: &str) -> EndpointSeen {
    let client = copperpour_ipc::KiCadIpcClient::new(address.to_string());
    let ping = client.ping_outcome();
    // KiCad's own answer settles it: a status, or the documents it names. A
    // reply that timed out or did not parse does not.
    let explicit = |error: &anyhow::Error| {
        error
            .downcast_ref::<copperpour_ipc::BoardTargetError>()
            .is_some()
            || copperpour_ipc::ApiStatusError::from_error(error).is_some()
    };
    let (listed, unsure, found) = match &ping {
        copperpour_ipc::PingOutcome::Responsive => match client.find_open_board(board) {
            Ok(_) => (
                true,
                false,
                client.wait_for_board_ready(std::time::Duration::ZERO),
            ),
            Err(error) => (false, !explicit(&error), Err(error)),
        },
        failed => (
            false,
            matches!(failed, copperpour_ipc::PingOutcome::RequestFailed { .. }),
            Err(anyhow::anyhow!(
                "{}",
                failed.failure_message().unwrap_or_default()
            )),
        ),
    };
    let found = found.map_err(|error| format!("{error:#}"));
    EndpointSeen {
        address: address.to_string(),
        holds_board: found.is_ok(),
        listed,
        responsive: ping.is_responsive(),
        not_ready: ping.kicad_not_ready(),
        unsure,
        answered: true,
        error: found.err(),
    }
}

/// An NNG request can keep waiting after its peer exits. Keep the original
/// board probe running for a busy editor, but check whether a fresh dial still
/// finds a listener. An inconclusive dial leaves the board probe in charge.
async fn look_for_board_or_disconnect(board: PathBuf, address: String) -> Option<EndpointSeen> {
    let probe = task::spawn_blocking({
        let address = address.clone();
        move || look_for_board(&board, &address)
    });
    let disconnected = async {
        loop {
            tokio::time::sleep(KICAD_IPC_POLL).await;
            let address = address.clone();
            let absent = task::spawn_blocking(move || {
                copperpour_ipc::KiCadIpcClient::new(address).no_listener_within(KICAD_IPC_POLL)
            })
            .await;
            if absent.unwrap_or(false) {
                break;
            }
        }
    };
    tokio::select! {
        biased;
        seen = probe => seen.ok(),
        () = disconnected => Some(EndpointSeen {
            address,
            holds_board: false,
            listed: false,
            responsive: false,
            not_ready: false,
            unsure: false,
            answered: true,
            error: Some("no IPC listener on recheck".to_string()),
        })
    }
}

/// Look at every endpoint at once, so one that takes its whole reply timeout
/// holds up none of the others. Once one holds the board, the rest get a
/// poll's time more, to find a second holder; one with no answer by then, or
/// by `until`, is pending, and its look ends on its own.
async fn look_for_board_at(
    board: &Path,
    addresses: Vec<String>,
    until: std::time::Instant,
) -> Vec<EndpointSeen> {
    let mut looks = tokio::task::JoinSet::new();
    for (index, address) in addresses.iter().cloned().enumerate() {
        let board = board.to_path_buf();
        looks.spawn(async move { (index, look_for_board_or_disconnect(board, address).await) });
    }
    let mut seen: Vec<Option<EndpointSeen>> = addresses.iter().map(|_| None).collect();
    let mut until = tokio::time::Instant::from_std(until);
    loop {
        match tokio::time::timeout_at(until, looks.join_next()).await {
            Ok(Some(Ok((index, Some(one))))) => {
                if one.holds_board {
                    until = until.min(tokio::time::Instant::now() + KICAD_IPC_POLL);
                }
                seen[index] = Some(one);
            }
            // A look that panicked leaves its endpoint pending.
            Ok(Some(Ok((_, None)) | Err(_))) => {}
            Ok(None) | Err(_) => break,
        }
    }
    addresses
        .into_iter()
        .zip(seen)
        .map(|(address, one)| one.unwrap_or_else(|| EndpointSeen::pending(address)))
        .collect()
}

/// Where `open_board` looks for the board.
struct Looking<'a> {
    endpoints: Box<dyn Fn() -> Vec<String> + Send + Sync + 'a>,
    /// Why a PCB editor started now could not be found there, if it could not.
    unreachable_editor: Option<String>,
}

impl<'a> Looking<'a> {
    /// Every candidate detection chooses among, or the configured endpoint
    /// alone. KiCad binds its socket in its own temporary directory, so an
    /// editor started now can serve a configured endpoint only if it is that.
    fn for_context(ctx: &'a ToolContext) -> Self {
        if ctx.rediscovers_ipc() {
            return Looking {
                endpoints: Box::new(|| ctx.ipc_candidates()),
                unreachable_editor: None,
            };
        }
        let configured = ctx.config.ipc_address.trim().to_string();
        let defaults = copperpour_ipc::candidate_socket_paths();
        let kicad_binds = configured.strip_prefix("ipc://").is_some_and(|path| {
            defaults
                .iter()
                .any(|default| same_socket_path(Path::new(path), default))
        });
        let unreachable_editor = if configured.is_empty() {
            Some("no KiCad endpoint is configured".to_string())
        } else {
            (!kicad_binds).then(|| {
                format!(
                    "the configured KiCad endpoint {} is not the socket KiCad binds ({}), so \
                     a PCB editor started now could not be found there",
                    copperpour_ipc::redact_endpoint(&configured),
                    defaults
                        .iter()
                        .map(|path| format!("ipc://{}", path.display()))
                        .collect::<Vec<_>>()
                        .join(" or ")
                )
            })
        };
        Looking {
            endpoints: Box::new(move || {
                Some(configured.clone())
                    .filter(|address| !address.is_empty())
                    .into_iter()
                    .collect()
            }),
            unreachable_editor,
        }
    }

    /// Each endpoint gets until `deadline`, and a look begun near or after it
    /// one poll's time, so its answer is still seen.
    async fn look(&self, board: &Path, deadline: std::time::Instant) -> Vec<EndpointSeen> {
        let until = deadline.max(std::time::Instant::now() + KICAD_IPC_POLL);
        look_for_board_at(board, (self.endpoints)(), until).await
    }
}

fn same_socket_path(a: &Path, b: &Path) -> bool {
    same_socket_path_for(a, b, cfg!(windows))
}

fn same_socket_path_for(a: &Path, b: &Path, case_insensitive: bool) -> bool {
    if !case_insensitive {
        return a == b;
    }
    let normalize = |path: &Path| {
        let s = path.as_os_str().to_string_lossy().replace('/', "\\");
        let mut parts: Vec<String> = Vec::new();
        for part in s.split('\\') {
            if part.is_empty() && !parts.is_empty() {
                continue;
            }
            parts.push(part.to_ascii_lowercase());
        }
        parts
    };
    normalize(a) == normalize(b)
}

/// What `open_board` reports about itself, whatever the outcome.
struct OpenBoardCall<'a> {
    board: &'a Path,
    shown: &'a str,
    timeout_seconds: u64,
    started: std::time::Instant,
}

impl OpenBoardCall<'_> {
    /// The answer once exactly one endpoint holds the board: recorded as a
    /// live observation and used by the calls that follow.
    fn found(
        &self,
        ctx: &ToolContext,
        seen: &[EndpointSeen],
        launched: bool,
    ) -> Option<CallToolResult> {
        let holders: Vec<&EndpointSeen> = seen.iter().filter(|e| e.holds_board).collect();
        match holders.as_slice() {
            [] => None,
            [holder] => {
                ctx.board_session.observe_live(self.board);
                ctx.select_ipc_endpoint(holder.address.clone());
                Some(CallToolResult::json(&json!({
                    "requested_board": self.shown,
                    "requested_open": true,
                    "launched": launched,
                    "ipc_address": copperpour_ipc::redact_endpoint(&holder.address),
                    "timed_out": false,
                    "timeout_seconds": self.timeout_seconds,
                    "elapsed_ms": self.started.elapsed().as_millis() as u64,
                    "endpoints": seen.iter().map(EndpointSeen::report).collect::<Vec<_>>(),
                })))
            }
            several => {
                let candidates: Vec<String> = several
                    .iter()
                    .map(|e| copperpour_ipc::redact_endpoint(&e.address))
                    .collect();
                Some(CallToolResult::error_kind(
                    ToolErrorKind::AmbiguousTarget {
                        target: self.shown.to_string(),
                        candidates: candidates.clone(),
                    },
                    format!(
                        "{} KiCad endpoints hold {}: {}. None was chosen; close the board in \
                         all but one and call open_board again.",
                        several.len(),
                        self.shown,
                        candidates.join(", ")
                    ),
                ))
            }
        }
    }

    /// The refusal while KiCad's lock beside the board is present, or could
    /// not be checked, and no endpoint in `seen` reports the board.
    fn locked(
        &self,
        seen: &[EndpointSeen],
        observed: super::live_board::EditorLock,
    ) -> Option<CallToolResult> {
        let endpoints = seen
            .iter()
            .map(|e| copperpour_ipc::redact_endpoint(&e.address))
            .collect::<Vec<_>>()
            .join(", ");
        let shown = self.shown;
        let (lock, message) = match observed {
            super::live_board::EditorLock::Absent => return None,
            super::live_board::EditorLock::Present(lock) => {
                let lock = copperpour_sexp::paths::display_path(&lock);
                let message = format!(
                    "KiCad's lock {lock} says {shown} is open, and no endpoint looked at reports \
                     it ({endpoints}). No PCB editor was started: a second one would stop at \
                     KiCad's \"already open\" dialog. If no KiCad has the board open, the lock \
                     is left from one that did not close it; remove it and call open_board again."
                );
                (lock, message)
            }
            super::live_board::EditorLock::Unreadable(lock, error) => {
                let lock = copperpour_sexp::paths::display_path(&lock);
                let message = format!(
                    "KiCad's lock {lock} could not be checked ({error}), and no endpoint looked \
                     at reports {shown} ({endpoints}). No PCB editor was started: a KiCad \
                     holding the board cannot be ruled out, and a second one would stop at \
                     KiCad's \"already open\" dialog. Make the lock's path checkable, then call \
                     open_board again."
                );
                (lock, message)
            }
        };
        Some(CallToolResult::error_kind(
            ToolErrorKind::Conflict { paths: vec![lock] },
            message,
        ))
    }

    /// The answer when no endpoint reported the board by the deadline.
    fn timed_out(&self, seen: &[EndpointSeen], launched: bool, note: &str) -> CallToolResult {
        CallToolResult::json(&json!({
            "requested_board": self.shown,
            "requested_open": false,
            "launched": launched,
            "ipc_address": null,
            "timed_out": true,
            "timeout_seconds": self.timeout_seconds,
            "elapsed_ms": self.started.elapsed().as_millis() as u64,
            "endpoints": seen.iter().map(EndpointSeen::report).collect::<Vec<_>>(),
            "note": note
        }))
    }
}

async fn handle_open_board(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    open_board(args, ctx, Looking::for_context(ctx)).await
}

async fn open_board(
    args: &serde_json::Value,
    ctx: &ToolContext,
    looking: Looking<'_>,
) -> anyhow::Result<CallToolResult> {
    let requested = match require_str(args, "board") {
        Ok(board) => PathBuf::from(board),
        Err(refusal) => return Ok(refusal),
    };
    if !requested
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("kicad_pcb"))
    {
        return Ok(invalid_arg("board", "must be a .kicad_pcb file"));
    }
    let board = match std::fs::canonicalize(&requested) {
        Ok(board) if board.is_file() => board,
        Ok(_) => return Ok(invalid_arg("board", "is not a file")),
        Err(_) => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&requested),
                format!("No board at {}.", requested.display()),
            ));
        }
    };
    let timeout_seconds = match timeout_seconds(args, 30) {
        Ok(timeout) => timeout,
        Err(refusal) => return Ok(refusal),
    };
    let display = match launch_display(args) {
        Ok(display) => display,
        Err(refusal) => return Ok(refusal),
    };
    let shown = copperpour_sexp::paths::display_path(&board);
    let call = OpenBoardCall {
        board: &board,
        shown: &shown,
        timeout_seconds,
        started: std::time::Instant::now(),
    };
    let deadline = call.started + std::time::Duration::from_secs(timeout_seconds);
    // The wait for another call counts against this one's timeout too.
    let Ok(_one_at_a_time) = tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        ctx.opening_board.lock(),
    )
    .await
    else {
        return Ok(call.timed_out(
            &[],
            false,
            "Another open_board call was still running at timeout_seconds.",
        ));
    };

    // An endpoint that has not said may hold the board, and an editor started
    // on it now would stop at KiCad's "already open" dialog: wait for it.
    let mut seen = looking.look(&board, deadline).await;
    loop {
        if let Some(answer) = call.found(ctx, &seen, false) {
            return Ok(answer);
        }
        if !seen.iter().any(EndpointSeen::undecided) {
            break;
        }
        if std::time::Instant::now() >= deadline {
            let note = if seen.iter().any(|e| e.not_ready) {
                crate::tools::NOT_READY_NOTE
            } else if seen.iter().any(|e| e.listed) {
                "An endpoint lists the board but served no read of it within \
                 timeout_seconds, as while KiCad refills zones, so no PCB editor was started."
            } else {
                "An endpoint gave no clear answer within timeout_seconds, so no PCB editor \
                 was started: a busy KiCad may hold the board."
            };
            return Ok(call.timed_out(&seen, false, note));
        }
        tokio::time::sleep(KICAD_IPC_POLL).await;
        seen = looking.look(&board, deadline).await;
    }
    if let Some(refusal) = call.locked(&seen, super::live_board::editor_lock(&board)) {
        return Ok(refusal);
    }
    // A KiCad answering at a configured endpoint keeps it, so an editor
    // started now would serve another, which the calls never use.
    if !ctx.rediscovers_ipc()
        && let Some(serving) = seen.iter().find(|e| e.responsive)
    {
        let endpoint = copperpour_ipc::redact_endpoint(&serving.address);
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::EditorUnavailable {
                editor: "pcb".to_string(),
                reason: format!(
                    "the configured KiCad endpoint {endpoint} answers without {shown} open"
                ),
            },
            format!(
                "The configured KiCad endpoint {endpoint} answers without {shown} open, and \
                     a PCB editor started now would serve a socket of its own, which a \
                     configured ipc_address or KICAD_API_SOCKET is never replaced by. Open the \
                     board in the KiCad at that endpoint, then call open_board again."
            ),
        ));
    }
    if let Some(reason) = &looking.unreachable_editor {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::EditorUnavailable {
                editor: "pcb".to_string(),
                reason: reason.clone(),
            },
            format!(
                "No PCB editor was started: {reason}. Open the board in the KiCad that serves \
                 it, or leave ipc_address and KICAD_API_SOCKET unset so the endpoint is \
                 detected, then call open_board again."
            ),
        ));
    }

    // `kicad -f pcb` would be the launcher's own road, but KiCad 10.0.8 exits
    // on a segmentation fault there: its PCB frame registers an API handler
    // before the launcher creates the API server (kicad/kicad.cpp:274, :298).
    let binary = crate::kicad_install::pcb_editor_or_default(
        &ctx.config.kicad_binary,
        &ctx.config.kicad_cli,
    );
    let mut cmd = std::process::Command::new(&binary);
    // The resolved path, as the lock checks resolve it; on Windows its display
    // form, without the `\\?\` prefix `canonicalize` adds.
    if cfg!(windows) {
        cmd.arg(&shown);
    } else {
        cmd.arg(&board);
    }
    if let Some(display) = &display {
        cmd.env("DISPLAY", display)
            .env("GDK_BACKEND", "x11")
            .env_remove("WAYLAND_DISPLAY");
    }
    let mut editor = match copperpour_viewer::launch::spawn(
        cmd,
        "KiCad's PCB editor",
        |line| tracing::warn!(target: "kicad", "{line}"),
    ) {
        Ok(editor) => editor,
        Err(e) => {
            return Ok(editor_unavailable(
                "pcb",
                format!("Failed to launch KiCad's PCB editor ({binary}): {e}"),
            ));
        }
    };
    editor.on_no_display(
        "Pass display (for example \":0\") to open the editor on the desktop's X display.",
    );

    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if let Err(message) = editor.watch(KICAD_IPC_POLL.min(remaining)).await {
            return Ok(editor_unavailable("pcb", message));
        }
        let seen = tokio::select! {
            seen = looking.look(&board, deadline) => seen,
            message = editor.exited() => return Ok(editor_unavailable("pcb", message)),
        };
        if let Some(answer) = call.found(ctx, &seen, true) {
            return Ok(answer);
        }
        if std::time::Instant::now() >= deadline {
            let note = if seen.iter().any(|e| e.not_ready) {
                crate::tools::NOT_READY_NOTE
            } else if cfg!(windows) && seen.iter().any(|e| e.responsive && !e.holds_board) {
                "No KiCad endpoint reported the board within timeout_seconds, and the PCB \
                 editor started for it is still running. On Windows, KiCad 10 does not bind \
                 a fallback api-<pid>.sock pipe when another KiCad (such as the Project \
                 Manager) already holds api.sock. Open the board from the running KiCad \
                 Project Manager, or close the other KiCad instance and call open_board again."
            } else {
                "No KiCad endpoint reported the board within timeout_seconds, and the PCB \
                 editor started for it is still running. Check that KiCad's IPC API server \
                 (api.enable_server in kicad_common.json) is enabled and no dialog is waiting; \
                 beside another KiCad it serves its own api-<pid>.sock."
            };
            return Ok(call.timed_out(&seen, true, note));
        }
    }
}

// ─── Copy routing pattern ─────────────────────────────────────────────────────

async fn handle_copy_routing_pattern(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    // All six are schema-required and each defaulted to 0.0. Omitting them all
    // was harmless — the source box collapsed to a point and matched nothing —
    // but a *partial* omission was not: drop only `dest_x`/`dest_y` and the
    // whole source region is duplicated onto the board origin and written to
    // the .kicad_pcb, reported as `{"copied": N}` (#218).
    let mut coords = [0.0f64; 6];
    for (slot, key) in coords
        .iter_mut()
        .zip(["src_x1", "src_y1", "src_x2", "src_y2", "dest_x", "dest_y"])
    {
        match require_f64(args, key) {
            Ok(v) => *slot = v,
            Err(e) => return Ok(e),
        }
    }
    let [src_x1, src_y1, src_x2, src_y2, dest_x, dest_y] = coords;
    // An inverted box used to select nothing and report success.
    for (field, low, high) in [("src_x2", src_x1, src_x2), ("src_y2", src_y1, src_y2)] {
        if high < low {
            return Ok(invalid_arg(
                field,
                format!("{high} is less than the region's minimum {low}"),
            ));
        }
    }

    let mut net_map = HashMap::new();
    if let Some(obj) = args["net_map"].as_object() {
        for (from, to) in obj {
            let Some(to) = to.as_str() else {
                return Ok(invalid_arg(
                    &format!("net_map.{from}"),
                    "must be a destination net name",
                ));
            };
            net_map.insert(from.clone(), to.to_string());
        }
    }

    let copy = RoutingCopy {
        region: [src_x1, src_y1, src_x2, src_y2],
        dx: round6(dest_x - src_x1),
        dy: round6(dest_y - src_y1),
        net_map,
    };
    if copy.dx == 0.0 && copy.dy == 0.0 {
        return Ok(invalid_arg(
            "dest_x",
            "the destination is the source anchor (src_x1, src_y1), so every copy would land \
             on its original",
        ));
    }
    // Asked before the file is read: it can be older than what KiCad holds.
    let live = (board.clone(), copy.clone());
    let write = attempt_ipc_write_or_file(
        ctx,
        &board,
        "routing copy",
        |refusal| {
            let operation = "copy_routing_pattern";
            preflight_refusal_kind(operation, refusal, |_, name| name.to_string())
        },
        move |client, document| {
            super::pcb_routing::copy_on_open_board(client, document, &live.0, &live.1)
        },
    );
    match write.await? {
        BoardWrite::Ipc(answer) | BoardWrite::Refused(answer) => return Ok(answer),
        BoardWrite::File(_) => {}
    }
    task::spawn_blocking(move || {
        let content = read_consistent(&board)?;
        match plan_routing_copy(&board, &content, &copy) {
            Ok(planned) => commit_routing_copy(&board, &content, &copy, &planned),
            Err(refusal) => Ok(refusal),
        }
    })
    .await?
}

/// What one `copy_routing_pattern` call asks for.
#[derive(Clone)]
pub(crate) struct RoutingCopy {
    /// The source region `[x1, y1, x2, y2]`, inclusive, with `x1 ≤ x2` and
    /// `y1 ≤ y2`.
    pub(crate) region: [f64; 4],
    pub(crate) dx: f64,
    pub(crate) dy: f64,
    pub(crate) net_map: HashMap<String, String>,
}

impl RoutingCopy {
    /// The reply for the copies `planned` made under `uuids`.
    pub(crate) fn reply(&self, planned: &PlannedCopy, uuids: &[String]) -> Value {
        let by_kind: serde_json::Map<String, Value> = ROUTING_KINDS
            .iter()
            .zip(planned.counts)
            .map(|(kind, n)| (kind.to_string(), json!(n)))
            .collect();
        let mut reply = json!({
            "copied": uuids.len(),
            "copied_by_kind": by_kind,
            "dx": self.dx,
            "dy": self.dy,
            "uuids": uuids,
            "excluded_crossing": planned.excluded_crossing,
        });
        if !planned.excluded_generated.is_empty() {
            reply["excluded_generated"] = json!(planned.excluded_generated);
        }
        if uuids.is_empty() {
            reply["note"] = json!(
                "No routing item to copy lies wholly inside the source region; the board was not \
                 modified"
            );
        }
        reply
    }
}

/// The copies to insert, and what was left out.
pub(crate) struct PlannedCopy {
    /// The board with the copies inserted; `None` when nothing is copied.
    content: Option<String>,
    /// The items copied, in the order of their copies `uuids`.
    pub(crate) sources: Vec<String>,
    uuids: Vec<String>,
    /// Copies per entry of [`ROUTING_KINDS`].
    counts: [usize; 3],
    excluded_crossing: Vec<Value>,
    /// Vias a KiCad 11 stitching area generated. A copy would be an ordinary
    /// via that the area no longer moves, renets or removes.
    excluded_generated: Vec<Value>,
}

const ROUTING_KINDS: [&str; 3] = ["segment", "arc", "via"];

/// The points that place a routing item, as KiCad writes it.
fn defining_points(kind: &str) -> &'static [&'static str] {
    match kind {
        "segment" => &["start", "end"],
        "arc" => &["start", "mid", "end"],
        _ => &["at"],
    }
}

/// An item's identity child: `uuid` since KiCad 8, `tstamp` before it.
fn identity_of(node: &SexpNode) -> Option<(&'static str, &str)> {
    ["uuid", "tstamp"]
        .into_iter()
        .find_map(|tag| Some((tag, node.find_str(tag)?)))
}

fn unreadable(board: &Path, reason: String) -> CallToolResult {
    let message = format!("Refusing to copy routing: {reason}. The board file was not modified.");
    CallToolResult::error_kind(
        ToolErrorKind::MalformedFile {
            path: board.display().to_string(),
            reason,
        },
        message,
    )
}

/// Plan the copy of every top-level `segment`, `arc` and `via` whose defining
/// points all lie in the region. An item with only some of them inside is
/// left out and named in `excluded_crossing`, so a copy is never a silent
/// subset of a track. An item whose points cannot be read refuses the whole
/// copy, wherever it is: without them, whether it is in the region is unknown.
pub(crate) fn plan_routing_copy(
    board: &Path,
    content: &str,
    copy: &RoutingCopy,
) -> Result<PlannedCopy, CallToolResult> {
    crate::tools::pcb_components::check_single_board_form(content)
        .map_err(|reason| unreadable(board, reason))?;
    if !copy.net_map.is_empty() {
        // A destination net with no pads is a typo, not a net: KiCad would
        // create it and DRC would report the copy unconnected.
        let tree = parse_sexp(content)
            .map_err(|e| unreadable(board, format!("the board does not parse: {e}")))?;
        if !names_nets_in_place(&tree) {
            return Err(invalid_arg(
                "net_map",
                "this board references nets by number, as boards before KiCad 10 do, and \
                 net_map renames by name; resave the board in KiCad 10 or omit net_map",
            ));
        }
        let nets = collect_net_keys(&tree);
        let mut map: Vec<_> = copy.net_map.iter().collect();
        map.sort();
        if let Some((from, to)) = map.into_iter().find(|(_, to)| !nets.contains(*to)) {
            return Err(invalid_arg(
                &format!("net_map.{from}"),
                format!("net '{to}' is not on this board"),
            ));
        }
    }
    let generated = copperpour_ipc::client::generated_vias(content)
        .map_err(|error| unreadable(board, format!("{error:#}")))?;
    let [x1, y1, x2, y2] = copy.region;
    let inside = |&(x, y): &(f64, f64)| x >= x1 && x <= x2 && y >= y1 && y <= y2;
    let eol = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };

    let mut insertion = String::new();
    let mut insert_at = content.len();
    let (mut sources, mut uuids) = (Vec::new(), Vec::new());
    let mut counts = [0usize; 3];
    let (mut excluded_crossing, mut excluded_generated) = (Vec::new(), Vec::new());
    for (start, end) in find_direct_child_blocks(content, "kicad_pcb") {
        let block = &content[start..end];
        let Some(kind_index) =
            block_tag(block).and_then(|tag| ROUTING_KINDS.iter().position(|k| *k == tag))
        else {
            continue;
        };
        let kind = ROUTING_KINDS[kind_index];
        // Copies go after the last routing item, where KiCad keeps them.
        insert_at = end;
        let node = parse_sexp(block)
            .map_err(|e| unreadable(board, format!("a {kind} does not parse: {e}")))?;
        let (identity_tag, id) =
            identity_of(&node).ok_or_else(|| unreadable(board, format!("a {kind} has no uuid")))?;
        let points = defining_points(kind);
        let xys: Vec<(f64, f64)> = points
            .iter()
            .map(|p| match node.find_all(p).as_slice() {
                [one] => exact_coordinate_pair(one),
                _ => None,
            })
            .collect::<Option<_>>()
            .ok_or_else(|| {
                unreadable(
                    board,
                    format!(
                        "{kind} {id} does not have exactly one readable ({}) point each",
                        points.join(", ")
                    ),
                )
            })?;
        if !xys.iter().any(inside) {
            continue;
        }
        if !xys.iter().all(inside) {
            excluded_crossing.push(json!({ "kind": kind, "uuid": id }));
            continue;
        }
        if let Some(area) = generated.get(id) {
            excluded_generated.push(json!({ "uuid": id, "stitching_area": area }));
            continue;
        }

        let new_uuid = new_uuid();
        let mut edits = Vec::new();
        for (child_start, child_end) in find_direct_child_blocks(block, kind) {
            let child = &block[child_start..child_end];
            let replacement = match block_tag(child) {
                Some(tag) if points.contains(&tag) => {
                    let (x, y) = xys[points.iter().position(|p| *p == tag).expect("guarded")];
                    format!("({tag} {} {})", round6(x + copy.dx), round6(y + copy.dy))
                }
                Some(tag) if tag == identity_tag => format!("({tag} \"{new_uuid}\")"),
                Some("net") => match node
                    .find("net")
                    .and_then(net_name)
                    .and_then(|name| copy.net_map.get(name))
                {
                    Some(to) => format!("(net \"{}\")", escape_sexp_string(to)),
                    None => continue,
                },
                _ => continue,
            };
            edits.push(SexpEdit::replace(child_start, child_end, replacement));
        }
        let line_start = content[..start].rfind('\n').map_or(0, |i| i + 1);
        let indent: String = content[line_start..start]
            .chars()
            .take_while(|c| c.is_whitespace())
            .collect();
        insertion.push_str(eol);
        insertion.push_str(&indent);
        insertion.push_str(&apply_edits(block.to_string(), edits));
        sources.push(id.to_string());
        uuids.push(new_uuid);
        counts[kind_index] += 1;
    }

    let content = (!uuids.is_empty()).then(|| {
        apply_edits(
            content.to_string(),
            vec![SexpEdit::insert(insert_at, insertion)],
        )
    });
    Ok(PlannedCopy {
        content,
        sources,
        uuids,
        counts,
        excluded_crossing,
        excluded_generated,
    })
}

/// Write the planned copies if the board still holds `expected`.
pub(crate) fn commit_routing_copy(
    board: &Path,
    expected: &str,
    copy: &RoutingCopy,
    planned: &PlannedCopy,
) -> anyhow::Result<CallToolResult> {
    let mut reply = copy.reply(planned, &planned.uuids);
    let Some(next) = &planned.content else {
        return Ok(CallToolResult::json(&reply));
    };

    // Under the lock, this rereads the file after the rename and compares it
    // with `next` byte for byte, so the planned counts are what the board now
    // holds.
    match write_atomic_if_unchanged(board, expected, next) {
        Ok(()) => {}
        Err(SexpError::Conflict { .. }) => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::Conflict {
                    paths: vec![board.display().to_string()],
                },
                "No routing was copied because the board changed after it was read. Read it \
                 again and retry.",
            ));
        }
        Err(error) => return Err(error.into()),
    }

    reply["warning"] = json!(crate::tools::pcb_board::FILE_ONLY_EDIT_WARNING);
    Ok(CallToolResult::json(&reply))
}
// ─── Symbol info ──────────────────────────────────────────────────────────────

// ─── Layer constraints ───────────────────────────────────────────────────────

async fn handle_set_layer_constraints(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let layer = match require_str(args, "layer") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    anyhow::ensure!(
        !layer.is_empty()
            && layer
                .chars()
                .all(|character| character.is_ascii_alphanumeric()
                    || character == '.'
                    || character == '_'),
        "Layer name contains unsupported characters"
    );
    let rules_path = sibling_custom_rules_path(&board);
    let min_clearance = args["min_clearance"].as_f64();
    let min_trace_width = args["min_trace_width"].as_f64();
    if min_clearance.is_none() && min_trace_width.is_none() {
        return Ok(CallToolResult::text(
            serde_json::to_string(&json!({
                "success": true,
                "layer": layer,
                "rules_file": rules_path,
                "changed": Vec::<String>::new()
            }))
            .unwrap(),
        ));
    }
    // `None` when there is no rules file yet: the write must then create one,
    // never replace a file that appeared in the meantime.
    let read = match tokio::fs::read_to_string(&rules_path).await {
        Ok(content) => Some(content),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let mut content = super::custom_rules::rules_base(read.as_deref());
    let mut changed = Vec::new();

    if let Some(clearance) = min_clearance {
        let rule_name = format!("copperpour:{layer}:clearance");
        let legacy_name = format!("konnect:{layer}:clearance");
        content = match upsert_layer_rule(
            &content,
            &rule_name,
            &legacy_name,
            &layer_rule(&rule_name, "clearance", clearance, &layer),
        ) {
            Ok(next) => next,
            Err(reason) => return Ok(malformed_rules_file(&rules_path, reason)),
        };
        changed.push(format!("clearance = {} on {}", clearance, layer));
    }

    if let Some(trace_width) = min_trace_width {
        let rule_name = format!("copperpour:{layer}:track_width");
        let legacy_name = format!("konnect:{layer}:track_width");
        content = match upsert_layer_rule(
            &content,
            &rule_name,
            &legacy_name,
            &layer_rule(&rule_name, "track_width", trace_width, &layer),
        ) {
            Ok(next) => next,
            Err(reason) => return Ok(malformed_rules_file(&rules_path, reason)),
        };
        changed.push(format!("min_trace_width = {} on {}", trace_width, layer));
    }

    if !changed.is_empty() {
        let rules_board = match crate::tools::rules_board(&board)? {
            Ok(rules_board) => rules_board,
            Err(refusal) => return Ok(refusal),
        };
        let checked = copperpour_tool_api::tools::dru_rules::check_rules(&content, &rules_board);
        if let Some(refusal) = super::custom_rules::rules_fault_refusal(
            "set_layer_constraints",
            &rules_path,
            &checked,
            "with these layer constraints",
        ) {
            return Ok(refusal);
        }
        let refusal = crate::tools::write_if_unchanged(
            &rules_path,
            "custom rules file",
            "set_layer_constraints",
            read.as_deref(),
            content,
        )?;
        if let Some(refusal) = refusal {
            return Ok(refusal);
        }
    }

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "success": true,
            "layer": layer,
            "rules_file": rules_path,
            "changed": changed
        }))
        .unwrap(),
    ))
}

// ─── Check clearance ─────────────────────────────────────────────────────────

async fn handle_check_clearance(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let source_selector = match super::board_source::BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };
    let ref1 = match require_str(args, "ref1") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let ref2 = match require_str(args, "ref2") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let mode = opt_str(args, "mode").unwrap_or("anchor");
    if !matches!(mode, "anchor" | "courtyard") {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "mode".to_string(),
                reason: format!("expected 'anchor' or 'courtyard', got '{mode}'"),
            },
            format!("Invalid mode '{mode}'; expected 'anchor' or 'courtyard'"),
        ));
    }

    // Prefer the exact unsaved board KiCad owns. Falling back only when the
    // requested board is not open gives both modes the same live/file
    // semantics and prevents a plausible answer from stale placement data.
    let super::placement::ObservedBoardSnapshot {
        content,
        legacy_source: source,
        domain_source,
        evidence,
    } = match super::placement::live_or_saved_board(
        ctx,
        &board,
        source_selector,
        "clearance measurement",
    )
    .await?
    {
        Ok(read) => read,
        Err(result) => return Ok(result),
    };
    let tree = copperpour_sexp::parser::parse_sexp(&content)?;

    if mode == "courtyard" {
        return courtyard_clearance_result(&tree, &ref1, &ref2, source, domain_source, evidence);
    }

    let pos1 = find_footprint_position(&tree, &ref1)?;
    let pos2 = find_footprint_position(&tree, &ref2)?;

    let dx = pos2.0 - pos1.0;
    let dy = pos2.1 - pos1.1;
    let distance = (dx * dx + dy * dy).sqrt();
    let anchor_distance_mm = (distance * 1000.0).round() / 1000.0;

    // The number has always been the distance between the two placement
    // anchors. Under a description that said "physical clearance" it was read
    // as copper-to-copper spacing and a 21 mm answer stood in for a 3 mm
    // courtyard gap (#410). Stage 1 names what the number is; `distance_mm`
    // stays as a deprecated alias so no consumer breaks before stage 2 adds
    // real geometry.
    let mut body = json!({
        "ref1": ref1,
        "ref2": ref2,
        "mode": "anchor",
        "source": source,
        "pos1": { "x": pos1.0, "y": pos1.1 },
        "pos2": { "x": pos2.0, "y": pos2.1 },
        "measurement": MEASUREMENT_ANCHOR_TO_ANCHOR,
        "anchor_distance_mm": anchor_distance_mm,
        "distance_mm": anchor_distance_mm,
        // A collection takes a self-describing plural noun
        // (docs/NAMING_CONVENTIONS.md): what it holds is field names.
        "deprecated_fields": ["distance_mm"],
        "note": "anchor-to-anchor distance only; not pad, trace or courtyard clearance — \
                 footprint size and shape are not considered. Use run_drc for clearance."
    });
    super::board_source::provenance(&mut body, json!({ "clearance": domain_source }), evidence);
    Ok(CallToolResult::json(&body))
}

/// Compatibility measurement retained by the default `anchor` mode. The
/// courtyard mode has its own explicitly named result; this value never
/// changes meaning.
const MEASUREMENT_ANCHOR_TO_ANCHOR: &str = "anchor_to_anchor";
const MEASUREMENT_COURTYARD_BBOX_EDGE: &str = "courtyard_bbox_edge_to_edge";

fn authored_courtyard(
    tree: &copperpour_sexp::parser::SexpNode,
    reference: &str,
) -> anyhow::Result<Result<copperpour_sexp::board::FootprintCourtyard, &'static str>> {
    let footprint_count = tree
        .find_all("footprint")
        .into_iter()
        .filter(|fp| footprint_reference_str(fp) == Some(reference))
        .count();
    match footprint_count {
        0 => anyhow::bail!("Footprint '{}' not found on board", reference),
        1 => {}
        count => anyhow::bail!(
            "Footprint reference '{}' is ambiguous: found {} instances",
            reference,
            count
        ),
    }

    let scan = copperpour_sexp::board::footprint_courtyards(tree);
    let Some(courtyard) = scan
        .items
        .iter()
        .find(|item| item.reference.as_deref() == Some(reference))
    else {
        return Ok(Err("courtyard_geometry_unreadable"));
    };
    if courtyard.bbox_source != copperpour_sexp::board::CourtyardSource::Courtyard {
        return Ok(Err("authored_courtyard_missing"));
    }
    Ok(Ok(courtyard.clone()))
}

fn side_name(side: copperpour_sexp::board::Side) -> &'static str {
    match side {
        copperpour_sexp::board::Side::Front => "front",
        copperpour_sexp::board::Side::Back => "back",
    }
}

fn bbox_json(bbox: (f64, f64, f64, f64)) -> serde_json::Value {
    json!({
        "min_x": bbox.0,
        "min_y": bbox.1,
        "max_x": bbox.2,
        "max_y": bbox.3
    })
}

fn courtyard_bbox_spacing(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> (f64, bool) {
    let dx = (a.0 - b.2).max(b.0 - a.2).max(0.0);
    let dy = (a.1 - b.3).max(b.1 - a.3).max(0.0);
    let clearance = ((dx * dx + dy * dy).sqrt() * 1000.0).round() / 1000.0;
    let overlaps = a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3;
    (clearance, overlaps)
}

fn courtyard_clearance_result(
    tree: &copperpour_sexp::parser::SexpNode,
    ref1: &str,
    ref2: &str,
    source: &str,
    domain_source: &str,
    evidence: serde_json::Value,
) -> anyhow::Result<CallToolResult> {
    let first = authored_courtyard(tree, ref1)?;
    let second = authored_courtyard(tree, ref2)?;
    if let Err(reason_code) = first {
        return Ok(courtyard_unavailable(
            ref1,
            ref2,
            source,
            domain_source,
            evidence,
            ref1,
            reason_code,
        ));
    }
    if let Err(reason_code) = second {
        return Ok(courtyard_unavailable(
            ref1,
            ref2,
            source,
            domain_source,
            evidence,
            ref2,
            reason_code,
        ));
    }
    let first = first.expect("checked above");
    let second = second.expect("checked above");
    let side1 = side_name(first.layer_side);
    let side2 = side_name(second.layer_side);
    if first.layer_side != second.layer_side {
        let mut body = json!({
            "ref1": ref1,
            "ref2": ref2,
            "mode": "courtyard",
            "source": source,
            "measurement": MEASUREMENT_COURTYARD_BBOX_EDGE,
            "available": false,
            "applicable": false,
            "courtyard_clearance_mm": serde_json::Value::Null,
            "overlaps": serde_json::Value::Null,
            "side1": side1,
            "side2": side2,
            "reason_code": "opposite_board_sides",
            "note": "Opposite-side courtyard spacing is not a same-side placement collision. Use run_drc for through-board and copper clearance."
        });
        super::board_source::provenance(&mut body, json!({ "clearance": domain_source }), evidence);
        return Ok(CallToolResult::json(&body));
    }

    let a = first.bbox;
    let b = second.bbox;
    let (clearance, overlaps) = courtyard_bbox_spacing(a, b);
    let mut body = json!({
        "ref1": ref1,
        "ref2": ref2,
        "mode": "courtyard",
        "source": source,
        "measurement": MEASUREMENT_COURTYARD_BBOX_EDGE,
        "available": true,
        "applicable": true,
        "courtyard_clearance_mm": clearance,
        "overlaps": overlaps,
        "side1": side1,
        "side2": side2,
        "geometry1": {
            "source": "authored_courtyard_bbox",
            "bbox": bbox_json(a),
            "rotation_deg": first.rotation_deg
        },
        "geometry2": {
            "source": "authored_courtyard_bbox",
            "bbox": bbox_json(b),
            "rotation_deg": second.rotation_deg
        },
        "note": "Axis-aligned board-space hull distance between authored courtyards; zero with overlaps=true means the hulls overlap. This is not copper clearance; use run_drc for electrical clearance."
    });
    super::board_source::provenance(&mut body, json!({ "clearance": domain_source }), evidence);
    Ok(CallToolResult::json(&body))
}

fn courtyard_unavailable(
    ref1: &str,
    ref2: &str,
    source: &str,
    domain_source: &str,
    evidence: serde_json::Value,
    unavailable_reference: &str,
    reason_code: &str,
) -> CallToolResult {
    let mut body = json!({
        "ref1": ref1,
        "ref2": ref2,
        "mode": "courtyard",
        "source": source,
        "measurement": MEASUREMENT_COURTYARD_BBOX_EDGE,
        "available": false,
        "applicable": serde_json::Value::Null,
        "courtyard_clearance_mm": serde_json::Value::Null,
        "overlaps": serde_json::Value::Null,
        "unavailable_reference": unavailable_reference,
        "reason_code": reason_code,
        "note": "An authored, fully readable courtyard is required for each footprint; pads and anchors are not substituted."
    });
    super::board_source::provenance(&mut body, json!({ "clearance": domain_source }), evidence);
    CallToolResult::json(&body)
}

/// Look up the board-space (x, y) position of a footprint by its reference designator.
fn find_footprint_position(
    tree: &copperpour_sexp::parser::SexpNode,
    reference: &str,
) -> anyhow::Result<(f64, f64)> {
    let matches: Vec<_> = tree
        .find_all("footprint")
        .into_iter()
        .filter(|fp| footprint_reference_str(fp) == Some(reference))
        .collect();
    let fp_node = match matches.as_slice() {
        [] => anyhow::bail!("Footprint '{}' not found on board", reference),
        [fp] => *fp,
        many => anyhow::bail!(
            "Footprint reference '{}' is ambiguous: found {} instances",
            reference,
            many.len()
        ),
    };

    // Either `(at ...)` or KiCad 10.99's `(transform ...)` (#74).
    let (fp_x, fp_y, _) =
        copperpour_sexp::board::footprint_placement(fp_node).map_err(|error| {
            anyhow::anyhow!(
                "Footprint '{}' has no usable placement anchor: {}",
                reference,
                error
            )
        })?;

    Ok((fp_x, fp_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    use copperpour_tool_api::test_support::test_ctx;

    #[test]
    fn health_timeout_is_bounded_and_typed() {
        assert_eq!(health_timeout_seconds(&json!({})).unwrap(), 5);
        assert_eq!(
            health_timeout_seconds(&json!({ "timeout_seconds": 17 })).unwrap(),
            17
        );
        for invalid in [json!(0), json!(301), json!(1.5), json!("5")] {
            let error = health_timeout_seconds(&json!({ "timeout_seconds": invalid }))
                .expect_err("out-of-range or non-integer timeout must be refused");
            assert!(error.is_error);
        }
    }

    #[test]
    fn standalone_editors_count_as_kicad_ui_processes() {
        for name in ["kicad", "pcbnew", "eeschema", "PCBNEW.EXE"] {
            assert!(is_kicad_process_name(name), "did not recognize {name}");
        }
        assert!(!is_kicad_process_name("kicad-cli"));
        assert!(!is_kicad_process_name("freerouting"));
        assert!(process_list_has_kicad(
            "/usr/bin/Finder\n/Applications/KiCad/pcbnew\n"
        ));
    }

    #[test]
    fn responsive_ipc_is_sufficient_running_evidence() {
        assert!(ui_running(false, true));
        assert!(ui_running(true, false));
        assert!(!ui_running(false, false));
    }

    #[tokio::test]
    async fn check_kicad_ui_names_why_ipc_did_not_answer() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = test_ctx();
        ctx.config.ipc_address =
            format!("ipc://{}", dir.path().join("no-kicad-here.sock").display());

        let result = handle_check_kicad_ui(&json!({ "timeout_seconds": 60 }), &ctx)
            .await
            .unwrap();
        let text = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        let response: serde_json::Value = serde_json::from_str(&text).unwrap();

        assert_eq!(response["timed_out"], false, "{response}");
        assert_eq!(response["ipc_responsive"], false, "{response}");
        assert_eq!(response["ipc_failure"]["kind"], "no_listener", "{response}");
        assert!(
            response["ipc_failure"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("Nothing is listening there")
                    && message.contains("api.enable_server")),
            "{response}"
        );
        assert!(response["ipc_failure"].get("note").is_none(), "{response}");
    }

    /// The first-run wizard holds KiCad at `AS_NOT_READY` for as long as it
    /// is open (#225).
    #[tokio::test]
    async fn check_kicad_ui_says_a_dialog_may_hold_a_kicad_that_is_not_ready() {
        let kicad = crate::test_support::MockIpcServer::not_ready("check-kicad-ui");
        let mut ctx = test_ctx();
        ctx.config.ipc_address = kicad.address().to_string();

        let result = handle_check_kicad_ui(&json!({ "timeout_seconds": 60 }), &ctx)
            .await
            .unwrap();
        let response: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();

        assert_eq!(
            response["ipc_failure"]["kind"], "request_failed",
            "{response}"
        );
        assert!(
            response["ipc_failure"]["note"]
                .as_str()
                .is_some_and(|note| note.contains("modal dialog")),
            "{response}"
        );
    }

    #[tokio::test]
    async fn health_deadline_returns_without_waiting_for_the_inner_future() {
        let timed_out = bounded_health_check(std::time::Duration::from_millis(1), async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            1
        })
        .await;
        assert!(timed_out.is_err());

        let completed = bounded_health_check(std::time::Duration::from_secs(1), async { 2 })
            .await
            .unwrap();
        assert_eq!(completed, 2);
    }

    fn blank_board() -> &'static str {
        "(kicad_pcb\n  (version 20250610)\n  (generator \"test\")\n  (general (thickness 1.6))\n  (paper \"A4\")\n  (layers\n    (0 \"F.Cu\" signal)\n    (31 \"B.Cu\" signal)\n    (44 \"Edge.Cuts\" user)\n  )\n  (setup (pad_to_mask_clearance 0))\n  (net 0 \"\")\n)\n"
    }

    fn blank_project() -> &'static str {
        "{\n  \"meta\": {\"filename\": \"board.kicad_pro\", \"version\": 1},\n  \"board\": {\"design_settings\": {}},\n  \"schematic\": {}\n}\n"
    }

    /// The readback names a requested rule the project does not hold, here
    /// KiCad's own file before any write.
    #[test]
    fn readback_names_a_rule_the_project_does_not_hold() {
        let project: Value = serde_json::from_str(include_str!(
            "../../../copperpour-sexp/tests/fixtures/placement/placement_fixture.kicad_pro"
        ))
        .unwrap();
        let rule = |arg| design_rules().iter().find(|rule| rule.arg == arg).unwrap();
        let held = (rule("min_text_height"), 0.8);
        let edge = (rule("min_copper_edge_clearance"), 0.2);
        assert_eq!(
            rules_not_holding(&project, &[held, edge]),
            ["min_copper_edge_clearance"]
        );
        assert!(rules_not_holding(&project, &[held]).is_empty());
        // A float one ULP off what the file holds is the same nm value.
        let ulp = (held.0, f64::from_bits(0.8f64.to_bits() + 1));
        assert!(rules_not_holding(&project, &[ulp]).is_empty());
    }

    /// The handler holds KiCad's ranges and the number type itself, for a call
    /// that skips dispatch.
    #[tokio::test]
    async fn set_design_rules_refuses_out_of_range_without_dispatch() {
        use crate::tools::design_rules_tests::{RANGES, assert_untouched, backdate};
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let project = dir.path().join("board.kicad_pro");
        std::fs::write(&board, blank_board()).unwrap();
        std::fs::write(&project, blank_project()).unwrap();
        let bytes = std::fs::read(&project).unwrap();
        let mtime = backdate(&project);
        let ctx = test_ctx();
        for (field, min, max) in RANGES {
            for value in [json!(min - 0.01), json!(max + 0.01), json!("1.0")] {
                let result =
                    handle_set_design_rules(&json!({ "board": board, field: value }), &ctx)
                        .await
                        .unwrap();
                assert!(result.is_error, "{field} = {value} was accepted");
                let body: Value = serde_json::from_str(&text_of(&result)).unwrap();
                assert_eq!(body["error"]["field"], field);
                assert_untouched(&project, &bytes, mtime, &format!("{field} = {value}"));
            }
        }
    }

    #[tokio::test]
    async fn set_design_rules_updates_project_json_without_touching_board() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let project = dir.path().join("board.kicad_pro");
        tokio::fs::write(&board, blank_board()).await.unwrap();
        tokio::fs::write(&project, blank_project()).await.unwrap();
        let original_board = tokio::fs::read(&board).await.unwrap();

        let args = json!({
            "board": board,
            "min_clearance": 0.25,
            "min_trace_width": 0.25,
            "min_via_drill": 0.30,
            "min_via_size": 0.70,
            "min_hole_to_hole": 0.45
        });
        let result = handle_set_design_rules(&args, &test_ctx()).await.unwrap();
        assert!(!result.is_error);

        assert_eq!(tokio::fs::read(&board).await.unwrap(), original_board);
        let project_json: serde_json::Value =
            serde_json::from_slice(&tokio::fs::read(&project).await.unwrap()).unwrap();
        let rules = &project_json["board"]["design_settings"]["rules"];
        assert_eq!(rules["min_clearance"], 0.25);
        assert_eq!(rules["min_track_width"], 0.25);
        assert_eq!(rules["min_through_hole_diameter"], 0.30);
        assert_eq!(rules["min_via_diameter"], 0.70);
        assert_eq!(rules["min_hole_to_hole"], 0.45);
    }

    #[test]
    fn live_rules_not_holding_checks_nm_and_absent_constraints() {
        use copperpour_ipc::proto::kiapi::board::MinimumConstraints;
        use copperpour_ipc::proto::kiapi::common::types::Distance;

        let by_arg = |arg: &str| design_rules().iter().find(|r| r.arg == arg).unwrap();
        let d = |value_nm| Some(Distance { value_nm });
        let constraints = MinimumConstraints {
            min_clearance: d(330_000),
            min_track_width: d(250_000),
            min_through_drill: d(300_000),
            min_via_size: d(500_000),
            hole_to_hole_min: d(270_000),
            min_via_annular_width: d(120_000),
            hole_clearance: d(260_000),
            copper_edge_clearance: d(-10_000),
            min_silk_text_height: d(800_000),
            min_silk_text_thickness: None,
            ..Default::default()
        };

        let matching = [
            (by_arg("min_clearance"), 0.33),
            (by_arg("min_trace_width"), 0.25),
            (by_arg("min_via_drill"), 0.30),
            (by_arg("min_via_size"), 0.50),
            (by_arg("min_hole_to_hole"), 0.27),
            (by_arg("min_via_annular_width"), 0.12),
            (by_arg("min_hole_clearance"), 0.26),
            (by_arg("min_copper_edge_clearance"), -0.01),
            (by_arg("min_text_height"), 0.80),
        ];
        assert!(live_rules_not_holding(&constraints, &matching).is_empty());

        let mismatched = [
            (by_arg("min_clearance"), 0.20),
            (by_arg("min_copper_edge_clearance"), 0.50),
            (by_arg("min_text_thickness"), 0.14),
        ];
        assert_eq!(
            live_rules_not_holding(&constraints, &mismatched),
            vec![
                "min_clearance",
                "min_copper_edge_clearance",
                "min_silk_line_width"
            ]
        );
    }

    fn text_of(result: &CallToolResult) -> String {
        copperpour_tool_api::test_support::result_text(result).to_owned()
    }

    fn project_json(project: &std::path::Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(project).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn set_predefined_sizes_writes_palette_and_leaves_the_board_alone() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let project = dir.path().join("board.kicad_pro");
        tokio::fs::write(&board, blank_board()).await.unwrap();
        tokio::fs::write(&project, blank_project()).await.unwrap();
        let original_board = tokio::fs::read(&board).await.unwrap();

        let result = handle_set_predefined_sizes(
            &json!({
                "board": board,
                "track_widths": [0.2, 0.5, 0.8],
                "via_dimensions": [
                    { "diameter": 0.6, "drill": 0.3 },
                    { "diameter": 0.8, "drill": 0.4 }
                ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));
        assert_eq!(tokio::fs::read(&board).await.unwrap(), original_board);

        let stored = project_json(&project);
        assert_eq!(
            stored["board"]["design_settings"]["track_widths"],
            json!([0.0, 0.2, 0.5, 0.8])
        );
        assert_eq!(
            stored["board"]["design_settings"]["via_dimensions"],
            json!([
                { "diameter": 0.0, "drill": 0.0 },
                { "diameter": 0.6, "drill": 0.3 },
                { "diameter": 0.8, "drill": 0.4 }
            ])
        );
        assert_eq!(stored["meta"]["filename"], json!("board.kicad_pro"));
    }

    #[tokio::test]
    async fn get_predefined_sizes_reads_what_set_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let project = dir.path().join("board.kicad_pro");
        tokio::fs::write(&board, blank_board()).await.unwrap();
        tokio::fs::write(&project, blank_project()).await.unwrap();
        handle_set_predefined_sizes(
            &json!({ "board": board, "track_widths": [0.2] }),
            &test_ctx(),
        )
        .await
        .unwrap();

        let result = handle_get_predefined_sizes(&json!({ "board": board }), &test_ctx())
            .await
            .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["track_widths"], json!([0.0, 0.2]));
        assert_eq!(
            body["via_dimensions"],
            json!([{ "diameter": 0.0, "drill": 0.0 }])
        );
    }

    #[tokio::test]
    async fn set_predefined_sizes_without_a_project_file_refuses_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        tokio::fs::write(&board, blank_board()).await.unwrap();
        let original_board = tokio::fs::read(&board).await.unwrap();

        let result = handle_set_predefined_sizes(
            &json!({ "board": board, "track_widths": [0.2] }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "{}", text_of(&result));
        assert!(
            text_of(&result).contains("kicad_pro"),
            "{}",
            text_of(&result)
        );
        assert_eq!(tokio::fs::read(&board).await.unwrap(), original_board);
        assert!(!dir.path().join("board.kicad_pro").exists());
    }

    #[tokio::test]
    async fn set_predefined_sizes_refuses_a_via_with_no_annular_ring() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let project = dir.path().join("board.kicad_pro");
        tokio::fs::write(&board, blank_board()).await.unwrap();
        tokio::fs::write(&project, blank_project()).await.unwrap();
        let original_project = tokio::fs::read(&project).await.unwrap();

        let result = handle_set_predefined_sizes(
            &json!({
                "board": board,
                "via_dimensions": [{ "diameter": 0.3, "drill": 0.3 }]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "{}", text_of(&result));
        assert!(
            text_of(&result).contains("greater than drill"),
            "{}",
            text_of(&result)
        );
        assert_eq!(tokio::fs::read(&project).await.unwrap(), original_project);
    }

    #[tokio::test]
    async fn set_predefined_sizes_omitting_vias_leaves_existing_vias_alone() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let project = dir.path().join("board.kicad_pro");
        tokio::fs::write(&board, blank_board()).await.unwrap();
        tokio::fs::write(&project, blank_project()).await.unwrap();
        handle_set_predefined_sizes(
            &json!({
                "board": board,
                "track_widths": [0.2],
                "via_dimensions": [{ "diameter": 0.6, "drill": 0.3 }]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();

        let result = handle_set_predefined_sizes(
            &json!({ "board": board, "track_widths": [0.2, 0.5] }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));
        let stored = project_json(&project);
        assert_eq!(
            stored["board"]["design_settings"]["track_widths"],
            json!([0.0, 0.2, 0.5])
        );
        assert_eq!(
            stored["board"]["design_settings"]["via_dimensions"],
            json!([
                { "diameter": 0.0, "drill": 0.0 },
                { "diameter": 0.6, "drill": 0.3 }
            ])
        );
    }

    #[tokio::test]
    async fn set_layer_constraints_writes_idempotent_custom_rules_file() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        tokio::fs::write(&board, blank_board()).await.unwrap();
        let original_board = tokio::fs::read(&board).await.unwrap();
        let args = json!({
            "board": board,
            "layer": "F.Cu",
            "min_clearance": 0.25,
            "min_trace_width": 0.25
        });

        for _ in 0..2 {
            let result = handle_set_layer_constraints(&args, &test_ctx())
                .await
                .unwrap();
            assert!(!result.is_error);
        }

        assert_eq!(tokio::fs::read(&board).await.unwrap(), original_board);
        let rules = tokio::fs::read_to_string(dir.path().join("board.kicad_dru"))
            .await
            .unwrap();
        assert!(rules.starts_with("(version 1)"));
        assert!(!rules.contains("konnect:"), "{rules}");
        assert_eq!(
            rules.matches("(rule \"copperpour:F.Cu:clearance\"").count(),
            1
        );
        assert_eq!(
            rules
                .matches("(rule \"copperpour:F.Cu:track_width\"")
                .count(),
            1
        );
        assert!(rules.contains("(constraint clearance (min 0.25mm))"));
        assert!(rules.contains("(constraint track_width (min 0.25mm))"));
        assert!(rules.contains("(layer \"F.Cu\")"));
    }

    #[tokio::test]
    async fn set_layer_constraints_migrates_legacy_konnect_rules_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::copy(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"),
            &board,
        )
        .unwrap();
        let rules_path = dir.path().join("board.kicad_dru");
        let initial = "\
(version 1)

(rule \"before\"
  (constraint clearance (min 0.15mm)))

(rule \"konnect:F.Cu:clearance\"
  (constraint clearance (min 0.25mm))
  (layer \"F.Cu\"))

(rule \"between\"
  (constraint clearance (min 0.2mm)))

(rule \"konnect:F.Cu:track_width\"
  (constraint track_width (min 0.2mm))
  (layer \"F.Cu\"))

(rule \"konnect:B.Cu:clearance\"
  (constraint clearance (min 0.3mm))
  (layer \"B.Cu\"))

(rule \"after\"
  (constraint clearance (min 0.5mm)))
";
        tokio::fs::write(&rules_path, initial).await.unwrap();

        let result = handle_set_layer_constraints(
            &json!({ "board": board, "layer": "F.Cu", "min_clearance": 0.4 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));

        let after_clearance = tokio::fs::read_to_string(&rules_path).await.unwrap();
        let checked = copperpour_tool_api::tools::dru_rules::check_rules(
            &after_clearance,
            &Default::default(),
        );
        assert!(checked.faults.is_empty(), "{:?}", checked.faults);
        let names: Vec<&str> = checked.rules.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "before",
                "copperpour:F.Cu:clearance",
                "between",
                "konnect:F.Cu:track_width",
                "konnect:B.Cu:clearance",
                "after",
            ]
        );
        assert!(!after_clearance.contains("konnect:F.Cu:clearance"));
        assert!(after_clearance.contains("(rule \"copperpour:F.Cu:clearance\"\n  (constraint clearance (min 0.4mm))\n  (layer \"F.Cu\"))"));
        assert!(after_clearance.contains("(rule \"konnect:F.Cu:track_width\"\n  (constraint track_width (min 0.2mm))\n  (layer \"F.Cu\"))"));
        assert!(after_clearance.contains("(rule \"konnect:B.Cu:clearance\"\n  (constraint clearance (min 0.3mm))\n  (layer \"B.Cu\"))"));

        let result = handle_set_layer_constraints(
            &json!({ "board": board, "layer": "F.Cu", "min_trace_width": 0.35 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));

        let after_width = tokio::fs::read_to_string(&rules_path).await.unwrap();
        let checked =
            copperpour_tool_api::tools::dru_rules::check_rules(&after_width, &Default::default());
        assert!(checked.faults.is_empty(), "{:?}", checked.faults);
        let names: Vec<&str> = checked.rules.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "before",
                "copperpour:F.Cu:clearance",
                "between",
                "copperpour:F.Cu:track_width",
                "konnect:B.Cu:clearance",
                "after",
            ]
        );
        assert!(!after_width.contains("konnect:F.Cu:track_width"));
        assert!(after_width.contains("(rule \"copperpour:F.Cu:track_width\"\n  (constraint track_width (min 0.35mm))\n  (layer \"F.Cu\"))"));
        assert!(after_width.contains("(rule \"konnect:B.Cu:clearance\"\n  (constraint clearance (min 0.3mm))\n  (layer \"B.Cu\"))"));

        let result = handle_set_layer_constraints(
            &json!({
                "board": board,
                "layer": "F.Cu",
                "min_clearance": 0.45,
                "min_trace_width": 0.4
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));

        let after_both = tokio::fs::read_to_string(&rules_path).await.unwrap();
        let checked =
            copperpour_tool_api::tools::dru_rules::check_rules(&after_both, &Default::default());
        assert!(checked.faults.is_empty(), "{:?}", checked.faults);
        let names: Vec<&str> = checked.rules.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "before",
                "copperpour:F.Cu:clearance",
                "between",
                "copperpour:F.Cu:track_width",
                "konnect:B.Cu:clearance",
                "after",
            ]
        );
        assert!(after_both.contains("(constraint clearance (min 0.45mm))"));
        assert!(after_both.contains("(constraint track_width (min 0.4mm))"));
    }

    #[tokio::test]
    async fn set_layer_constraints_prefers_copperpour_rule_when_both_prefixes_exist() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::copy(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"),
            &board,
        )
        .unwrap();
        let rules_path = dir.path().join("board.kicad_dru");
        let initial = "\
(version 1)

(rule \"konnect:F.Cu:clearance\"
  (constraint clearance (min 0.2mm))
  (layer \"F.Cu\"))

(rule \"copperpour:F.Cu:clearance\"
  (constraint clearance (min 0.25mm))
  (layer \"F.Cu\"))

(rule \"konnect:F.Cu:track_width\"
  (constraint track_width (min 0.15mm))
  (layer \"F.Cu\"))

(rule \"copperpour:F.Cu:track_width\"
  (constraint track_width (min 0.2mm))
  (layer \"F.Cu\"))
";
        tokio::fs::write(&rules_path, initial).await.unwrap();

        let result = handle_set_layer_constraints(
            &json!({
                "board": board,
                "layer": "F.Cu",
                "min_clearance": 0.4,
                "min_trace_width": 0.35
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));

        let updated = tokio::fs::read_to_string(&rules_path).await.unwrap();
        let checked =
            copperpour_tool_api::tools::dru_rules::check_rules(&updated, &Default::default());
        assert!(checked.faults.is_empty(), "{:?}", checked.faults);
        let names: Vec<&str> = checked.rules.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "konnect:F.Cu:clearance",
                "copperpour:F.Cu:clearance",
                "konnect:F.Cu:track_width",
                "copperpour:F.Cu:track_width",
            ]
        );
        assert!(
            updated
                .contains("(rule \"konnect:F.Cu:clearance\"\n  (constraint clearance (min 0.2mm))")
        );
        assert!(
            updated.contains(
                "(rule \"copperpour:F.Cu:clearance\"\n  (constraint clearance (min 0.4mm))"
            )
        );
        assert!(updated.contains(
            "(rule \"konnect:F.Cu:track_width\"\n  (constraint track_width (min 0.15mm))"
        ));
        assert!(updated.contains(
            "(rule \"copperpour:F.Cu:track_width\"\n  (constraint track_width (min 0.35mm))"
        ));
    }

    #[tokio::test]
    async fn set_layer_constraints_ignores_commented_rules_when_migrating() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::copy(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"),
            &board,
        )
        .unwrap();
        let rules_path = dir.path().join("board.kicad_dru");
        let clearance_comment = "# (rule \"copperpour:F.Cu:clearance\" (constraint clearance (min 0.2mm)) (layer \"F.Cu\"))";
        let width_comment = "# (rule \"copperpour:F.Cu:track_width\" (constraint track_width (min 0.2mm)) (layer \"F.Cu\"))";
        let initial = format!(
            "\
(version 1)

{clearance_comment}
{width_comment}
(rule \"konnect:F.Cu:clearance\"
  (constraint clearance (min 0.2mm))
  (layer \"F.Cu\"))

(rule \"konnect:F.Cu:track_width\"
  (constraint track_width (min 0.15mm))
  (layer \"F.Cu\"))
"
        );
        tokio::fs::write(&rules_path, initial).await.unwrap();

        let result = handle_set_layer_constraints(
            &json!({
                "board": board,
                "layer": "F.Cu",
                "min_clearance": 0.4,
                "min_trace_width": 0.35
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));

        let updated = tokio::fs::read_to_string(&rules_path).await.unwrap();
        let checked =
            copperpour_tool_api::tools::dru_rules::check_rules(&updated, &Default::default());
        assert!(checked.faults.is_empty(), "{:?}\n{updated}", checked.faults);
        let names: Vec<&str> = checked.rules.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["copperpour:F.Cu:clearance", "copperpour:F.Cu:track_width"]
        );
        assert!(updated.contains(clearance_comment), "{updated}");
        assert!(updated.contains(width_comment), "{updated}");
        assert!(!updated.contains("konnect:F.Cu:"), "{updated}");
        assert!(
            updated.contains("(constraint clearance (min 0.4mm))"),
            "{updated}"
        );
        assert!(
            updated.contains("(constraint track_width (min 0.35mm))"),
            "{updated}"
        );
    }

    #[tokio::test]
    async fn set_layer_constraints_refuses_rules_file_with_open_string() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::copy(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"),
            &board,
        )
        .unwrap();
        let rules_path = dir.path().join("board.kicad_dru");
        let initial = "\
(version 1)

(rule \"copperpour:F.Cu:clearance\"
  (constraint clearance (min 0.25mm))
  (layer \"F.Cu\"))

(rule \"broken
";
        tokio::fs::write(&rules_path, initial).await.unwrap();

        // Each constraint arm must refuse on its own: a `min_trace_width`-only
        // call never reaches the clearance arm, so it needs its own probe.
        for _ in 0..2 {
            for arguments in [
                json!({ "board": board, "layer": "F.Cu", "min_clearance": 0.4 }),
                json!({ "board": board, "layer": "F.Cu", "min_trace_width": 0.35 }),
            ] {
                let result = handle_set_layer_constraints(&arguments, &test_ctx())
                    .await
                    .unwrap();
                assert!(result.is_error, "{}", text_of(&result));
                let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
                assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
                assert_eq!(
                    tokio::fs::read_to_string(&rules_path).await.unwrap(),
                    initial
                );
            }
        }
    }

    #[tokio::test]
    async fn set_layer_constraints_refuses_rules_file_with_unbalanced_parentheses() {
        let cases = [
            // A stray `(` ahead of the rule leaves it nested, so a depth-only
            // lookup would miss it and append a duplicate.
            "\
(version 1)
(
(rule \"copperpour:F.Cu:clearance\"
  (constraint clearance (min 0.25mm))
  (layer \"F.Cu\"))
",
            // An extra `)` after the rule.
            "\
(version 1)

(rule \"copperpour:F.Cu:clearance\"
  (constraint clearance (min 0.25mm))
  (layer \"F.Cu\")))
",
        ];
        for initial in cases {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("board.kicad_pcb");
            std::fs::copy(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"),
                &board,
            )
            .unwrap();
            let rules_path = dir.path().join("board.kicad_dru");
            tokio::fs::write(&rules_path, initial).await.unwrap();

            // As above, probe each constraint arm on its own.
            for _ in 0..2 {
                for arguments in [
                    json!({ "board": board, "layer": "F.Cu", "min_clearance": 0.4 }),
                    json!({ "board": board, "layer": "F.Cu", "min_trace_width": 0.35 }),
                ] {
                    let result = handle_set_layer_constraints(&arguments, &test_ctx())
                        .await
                        .unwrap();
                    assert!(result.is_error, "{}", text_of(&result));
                    let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
                    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
                    assert_eq!(
                        tokio::fs::read_to_string(&rules_path).await.unwrap(),
                        initial
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn set_layer_constraints_starts_empty_and_whitespace_rules_files_with_version() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
        for (label, initial, expected_eol) in [
            ("empty", "", "\n"),
            ("lf whitespace", "  \n\t\n", "\n"),
            ("crlf whitespace", " \r\n\t\r\n", "\r\n"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("board.kicad_pcb");
            std::fs::copy(&fixture, &board).unwrap();
            let rules_path = dir.path().join("board.kicad_dru");
            tokio::fs::write(&rules_path, initial).await.unwrap();

            let result = handle_set_layer_constraints(
                &json!({ "board": board, "layer": "F.Cu", "min_clearance": 0.4 }),
                &test_ctx(),
            )
            .await
            .unwrap();
            assert!(!result.is_error, "{label}: {}", text_of(&result));

            let written = tokio::fs::read_to_string(&rules_path).await.unwrap();
            assert!(
                written.starts_with(&format!("(version 1){expected_eol}{expected_eol}")),
                "{label}: {written:?}"
            );
            if expected_eol == "\r\n" {
                let bytes = written.as_bytes();
                let bare_lf = (0..bytes.len())
                    .filter(|&i| bytes[i] == b'\n' && (i == 0 || bytes[i - 1] != b'\r'))
                    .count();
                assert_eq!(bare_lf, 0, "{label}: {written:?}");
            }
            let checked =
                copperpour_tool_api::tools::dru_rules::check_rules(&written, &Default::default());
            assert!(
                checked.faults.is_empty(),
                "{label}: {:?}\n{written}",
                checked.faults
            );
            assert!(
                written.contains("(rule \"copperpour:F.Cu:clearance\""),
                "{label}: {written:?}"
            );
            assert!(
                written.contains("(constraint clearance (min 0.4mm))"),
                "{label}: {written:?}"
            );
        }
    }

    #[tokio::test]
    async fn set_layer_constraints_refuses_comment_only_and_invalid_rules_files_without_writing() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
        for (label, initial, layer, expected_reason) in [
            (
                "comment only",
                "# notes\n",
                "F.Cu",
                "the file must open with (version 1)",
            ),
            (
                "rule without version",
                "(rule \"existing\" (constraint clearance (min 0.2mm)))\n",
                "F.Cu",
                "the file must open with (version 1)",
            ),
            (
                "versioned invalid rule",
                "(version 1)\n\n(rule \"bad\" (constraint bogus (min 1mm)))\n",
                "F.Cu",
                "bogus",
            ),
            (
                "unknown requested layer",
                "(version 1)\n",
                "NotALayer",
                "NotALayer",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("board.kicad_pcb");
            std::fs::copy(&fixture, &board).unwrap();
            let rules_path = dir.path().join("board.kicad_dru");
            tokio::fs::write(&rules_path, initial).await.unwrap();

            let result = handle_set_layer_constraints(
                &json!({ "board": board, "layer": layer, "min_clearance": 0.4 }),
                &test_ctx(),
            )
            .await
            .unwrap();
            assert!(result.is_error, "{label}: {}", text_of(&result));
            let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
            assert_eq!(body["error"]["kind"], "plan_blocked", "{label}: {body}");
            assert_eq!(
                body["error"]["operation"], "set_layer_constraints",
                "{label}: {body}"
            );
            let reasons = body["error"]["reasons"].as_array().unwrap();
            assert!(
                reasons
                    .iter()
                    .filter_map(|reason| reason.as_str())
                    .any(|reason| reason.contains(expected_reason)),
                "{label}: expected {expected_reason:?} in {reasons:?}"
            );
            assert_eq!(
                tokio::fs::read(&rules_path).await.unwrap(),
                initial.as_bytes(),
                "{label}: rules file changed"
            );
        }
    }

    /// A net chain rule already in the file holds up the write beside a KiCad
    /// 10 board, whose rules file it disables, and not beside a KiCad 11 one.
    #[tokio::test]
    async fn set_layer_constraints_reads_net_chain_rules_by_the_board_format() {
        let rules = "(version 1)\n\n(rule \"chain\"\n  (constraint stub_length (max 1mm)))\n";
        for (fixture, refused) in [
            (Some("specctra_two_resistors.kicad_pcb"), true),
            (Some("net_chains_kicad11.kicad_pcb"), false),
            (None, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("board.kicad_pcb");
            if let Some(fixture) = fixture {
                std::fs::copy(
                    copperpour_tool_api::test_support::core_fixture(fixture),
                    &board,
                )
                .unwrap();
            }
            let rules_path = dir.path().join("board.kicad_dru");
            std::fs::write(&rules_path, rules).unwrap();
            let result = handle_set_layer_constraints(
                &json!({ "board": board, "layer": "F.Cu", "min_clearance": 0.4 }),
                &test_ctx(),
            )
            .await
            .unwrap();
            assert_eq!(
                result.is_error,
                refused,
                "{fixture:?}: {}",
                text_of(&result)
            );
            let after = std::fs::read_to_string(&rules_path).unwrap();
            assert_eq!(after == rules, refused, "{fixture:?}: {after}");
            assert!(after.starts_with(rules.trim_end()), "{fixture:?}: {after}");
        }
    }

    /// KiCad 11's `hole_aspect_ratio` and `microvia_stack_depth` hold up the
    /// write beside a KiCad 10 board, and not beside a KiCad 11 one or no board.
    #[tokio::test]
    async fn set_layer_constraints_reads_hole_and_stack_rules_by_the_board_format() {
        for constraint in [
            "(constraint hole_aspect_ratio (max 8))",
            "(constraint microvia_stack_depth (max 2))",
        ] {
            let rules = format!("(version 1)\n\n(rule \"vias\"\n  {constraint})\n");
            for (fixture, refused) in [
                (Some("specctra_two_resistors.kicad_pcb"), true),
                (Some("via_stacks_kicad11.kicad_pcb"), false),
                (None, false),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let board = dir.path().join("board.kicad_pcb");
                if let Some(fixture) = fixture {
                    std::fs::copy(
                        copperpour_tool_api::test_support::core_fixture(fixture),
                        &board,
                    )
                    .unwrap();
                }
                let rules_path = dir.path().join("board.kicad_dru");
                std::fs::write(&rules_path, &rules).unwrap();
                let result = handle_set_layer_constraints(
                    &json!({ "board": board, "layer": "F.Cu", "min_clearance": 0.4 }),
                    &test_ctx(),
                )
                .await
                .unwrap();
                assert_eq!(
                    result.is_error,
                    refused,
                    "{constraint} @ {fixture:?}: {}",
                    text_of(&result)
                );
                let after = std::fs::read_to_string(&rules_path).unwrap();
                assert_eq!(
                    after == rules,
                    refused,
                    "{constraint} @ {fixture:?}: {after}"
                );
                assert!(
                    after.starts_with(rules.trim_end()),
                    "{constraint} @ {fixture:?}: {after}"
                );
            }
        }
    }

    #[tokio::test]
    async fn set_layer_constraints_accepts_board_user_layers_and_refuses_malformed_board() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
        let silk_rules = "\
(version 1)

(rule \"silk\"
  (layer \"F.Silkscreen\")
  (constraint silk_clearance (min 0.2mm)))
";

        // (a) Valid board defining user layer "F.Silkscreen".
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::copy(&fixture, &board).unwrap();
        let rules_path = dir.path().join("board.kicad_dru");
        tokio::fs::write(&rules_path, silk_rules).await.unwrap();

        let result = handle_set_layer_constraints(
            &json!({ "board": board, "layer": "F.Cu", "min_clearance": 0.4 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));
        let written = tokio::fs::read_to_string(&rules_path).await.unwrap();
        assert!(written.contains("(layer \"F.Silkscreen\")"), "{written}");
        assert!(
            written.contains("(rule \"copperpour:F.Cu:clearance\""),
            "{written}"
        );

        // (b) Non-UTF-8 board.kicad_pcb returns malformed_file without touching .kicad_dru.
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        tokio::fs::write(&board, b"(kicad_pcb \xff\xfe)")
            .await
            .unwrap();
        let rules_path = dir.path().join("board.kicad_dru");
        tokio::fs::write(&rules_path, "(version 1)\n")
            .await
            .unwrap();

        let result = handle_set_layer_constraints(
            &json!({ "board": board, "layer": "F.Cu", "min_clearance": 0.4 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "non-UTF-8 board: {}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
        assert_eq!(body["error"]["path"], board.display().to_string(), "{body}");
        assert!(
            !body["error"]["reason"].as_str().unwrap_or("").is_empty(),
            "{body}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap_or("")
                .contains("Cannot read board file"),
            "{body}"
        );
        assert_eq!(
            tokio::fs::read_to_string(&rules_path).await.unwrap(),
            "(version 1)\n"
        );

        // (c) Malformed S-expression board.kicad_pcb returns malformed_file without touching .kicad_dru.
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        tokio::fs::write(&board, "(kicad_pcb").await.unwrap();
        let rules_path = dir.path().join("board.kicad_dru");
        tokio::fs::write(&rules_path, "(version 1)\n")
            .await
            .unwrap();

        let result = handle_set_layer_constraints(
            &json!({ "board": board, "layer": "F.Cu", "min_clearance": 0.4 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "malformed board: {}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
        assert_eq!(body["error"]["path"], board.display().to_string(), "{body}");
        assert!(
            !body["error"]["reason"].as_str().unwrap_or("").is_empty(),
            "{body}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap_or("")
                .contains("Cannot read board layers"),
            "{body}"
        );
        assert_eq!(
            tokio::fs::read_to_string(&rules_path).await.unwrap(),
            "(version 1)\n"
        );

        // (d) Directory passed as board returns invalid_argument without touching .kicad_dru.
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::create_dir(&board).unwrap();
        let rules_path = board.with_extension("kicad_dru");
        tokio::fs::write(&rules_path, "(version 1)\n")
            .await
            .unwrap();

        let result = handle_set_layer_constraints(
            &json!({ "board": board, "layer": "F.Cu", "min_clearance": 0.4 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "directory board: {}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "board", "{body}");
        assert!(
            body["message"].as_str().unwrap_or("").contains("directory"),
            "{body}"
        );
        assert_eq!(
            tokio::fs::read(&rules_path).await.unwrap(),
            b"(version 1)\n"
        );
    }

    #[tokio::test]
    async fn set_layer_constraints_without_constraints_skips_file_reads() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let rules_path = dir.path().join("board.kicad_dru");
        let bad_board = b"(kicad_pcb";
        let bad_rules = b"\xff\xfe";
        tokio::fs::write(&board, bad_board).await.unwrap();
        tokio::fs::write(&rules_path, bad_rules).await.unwrap();

        let result =
            handle_set_layer_constraints(&json!({ "board": board, "layer": "F.Cu" }), &test_ctx())
                .await
                .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["success"], true, "{body}");
        assert_eq!(body["changed"], json!([]), "{body}");
        assert_eq!(tokio::fs::read(&board).await.unwrap(), bad_board);
        assert_eq!(tokio::fs::read(&rules_path).await.unwrap(), bad_rules);
    }

    /// #410 stage 1: the number is the distance between two placement
    /// anchors, and the response now says so. Real KiCad-saved board
    /// (`specctra_two_resistors.kicad_pcb`, see its README).
    #[tokio::test]
    async fn check_clearance_names_its_measurement_and_keeps_the_alias() {
        let board = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
        let result = handle_check_clearance(
            &json!({ "board": board.to_str().unwrap(), "ref1": "R1", "ref2": "R2" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));
        let value: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();

        assert_eq!(value["measurement"], MEASUREMENT_ANCHOR_TO_ANCHOR);
        assert_eq!(value["mode"], "anchor");
        assert_eq!(value["source"], "saved_file");
        // The alias is the same number, not a second measurement.
        assert_eq!(value["anchor_distance_mm"], value["distance_mm"]);
        assert_eq!(value["deprecated_fields"], json!(["distance_mm"]));
        assert!(value.get("deprecated").is_none());
        // And the number is exactly the anchor-to-anchor distance of the two
        // positions the response itself reports.
        let dx = value["pos2"]["x"].as_f64().unwrap() - value["pos1"]["x"].as_f64().unwrap();
        let dy = value["pos2"]["y"].as_f64().unwrap() - value["pos1"]["y"].as_f64().unwrap();
        let expected = ((dx * dx + dy * dy).sqrt() * 1000.0).round() / 1000.0;
        assert_eq!(value["anchor_distance_mm"].as_f64().unwrap(), expected);
        assert!(
            value["note"]
                .as_str()
                .unwrap()
                .contains("not pad, trace or courtyard clearance")
        );
    }

    fn sexp_fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../copperpour-sexp/tests/fixtures")
            .join(name)
    }

    /// #410 stage 2: values are pinned independently in the copperpour-sexp
    /// fixture tests from KiCad-authored geometry. C1 and R1 are both rotated;
    /// their transformed courtyard hulls have a 4.455 mm vertical gap.
    /// Anchor distance is deliberately much larger, which is the negative
    /// control against restoring the original implementation.
    #[tokio::test]
    async fn check_clearance_measures_rotated_authored_courtyards_not_anchors() {
        let board = sexp_fixture("ecc83-pp.kicad_pcb");
        let courtyard = handle_check_clearance(
            &json!({
                "board": board,
                "ref1": "C1",
                "ref2": "R1",
                "mode": "courtyard"
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!courtyard.is_error, "{}", text_of(&courtyard));
        let courtyard: serde_json::Value = serde_json::from_str(&text_of(&courtyard)).unwrap();
        assert_eq!(courtyard["measurement"], MEASUREMENT_COURTYARD_BBOX_EDGE);
        assert_eq!(courtyard["available"], true);
        assert_eq!(courtyard["applicable"], true);
        assert_eq!(courtyard["courtyard_clearance_mm"], 4.455);
        assert_eq!(courtyard["overlaps"], false);
        assert_eq!(courtyard["geometry1"]["rotation_deg"], 90.0);
        assert_eq!(courtyard["geometry2"]["rotation_deg"], -90.0);

        let anchor = handle_check_clearance(
            &json!({ "board": board, "ref1": "C1", "ref2": "R1" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let anchor: serde_json::Value = serde_json::from_str(&text_of(&anchor)).unwrap();
        assert!(anchor["anchor_distance_mm"].as_f64().unwrap() > 8.0);
        assert_ne!(
            anchor["anchor_distance_mm"],
            courtyard["courtyard_clearance_mm"]
        );
    }

    #[tokio::test]
    async fn check_clearance_refuses_pad_or_anchor_fallback_as_courtyard() {
        let result = handle_check_clearance(
            &json!({
                "board": sexp_fixture("RoyalBlue54L-NFC-Antenna.kicad_pcb"),
                "ref1": "J1",
                "ref2": "REF**",
                "mode": "courtyard"
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));
        let value: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(value["available"], false);
        assert_eq!(value["courtyard_clearance_mm"], serde_json::Value::Null);
        assert_eq!(value["unavailable_reference"], "J1");
        assert_eq!(value["reason_code"], "authored_courtyard_missing");
    }

    #[tokio::test]
    async fn check_clearance_reports_malformed_courtyard_as_unavailable() {
        let original = std::fs::read_to_string(sexp_fixture("ecc83-pp.kicad_pcb")).unwrap();
        let malformed = original.replacen("(end 7.75 0)", "(end unreadable 0)", 1);
        assert_ne!(malformed, original, "fixture premise changed");
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("malformed.kicad_pcb");
        std::fs::write(&board, malformed).unwrap();

        let result = handle_check_clearance(
            &json!({
                "board": board,
                "ref1": "C1",
                "ref2": "R1",
                "mode": "courtyard"
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));
        let value: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(value["available"], false);
        assert_eq!(value["unavailable_reference"], "C1");
        assert_eq!(value["reason_code"], "courtyard_geometry_unreadable");
    }

    #[tokio::test]
    async fn check_clearance_reports_same_side_courtyard_overlap_explicitly() {
        let original = std::fs::read_to_string(sexp_fixture("ecc83-pp.kicad_pcb")).unwrap();
        let overlapping =
            original.replacen("(at 136.271 107.95 -90)", "(at 141.605 99.695 -90)", 1);
        assert_ne!(overlapping, original, "fixture premise changed");
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("overlap.kicad_pcb");
        std::fs::write(&board, overlapping).unwrap();

        let result = handle_check_clearance(
            &json!({
                "board": board,
                "ref1": "C1",
                "ref2": "R1",
                "mode": "courtyard"
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));
        let value: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(value["available"], true);
        assert_eq!(value["courtyard_clearance_mm"], 0.0);
        assert_eq!(value["overlaps"], true);
    }

    #[tokio::test]
    async fn check_clearance_marks_opposite_board_sides_not_applicable() {
        let result = handle_check_clearance(
            &json!({
                "board": sexp_fixture("pic_programmer.kicad_pcb"),
                "ref1": "C1",
                "ref2": "JP1",
                "mode": "courtyard"
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));
        let value: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(value["available"], false);
        assert_eq!(value["applicable"], false);
        assert_eq!(value["reason_code"], "opposite_board_sides");
        assert_eq!(value["side1"], "front");
        assert_eq!(value["side2"], "back");
    }

    #[test]
    fn courtyard_bbox_spacing_distinguishes_overlap_from_touching() {
        assert_eq!(
            courtyard_bbox_spacing((0.0, 0.0, 2.0, 2.0), (1.0, 1.0, 3.0, 3.0)),
            (0.0, true)
        );
        assert_eq!(
            courtyard_bbox_spacing((0.0, 0.0, 2.0, 2.0), (2.0, 0.0, 4.0, 2.0)),
            (0.0, false)
        );
    }

    /// The description is the contract an LLM reads before calling. It must
    /// not claim clearance again; this pins the wording, not just the code.
    #[test]
    fn check_clearance_schema_and_description_name_both_measurements() {
        let tool = tools()
            .into_iter()
            .find(|tool| tool.name == "check_clearance")
            .expect("check_clearance is registered");
        let description = tool.description.to_lowercase();
        assert!(description.contains("anchor"), "{description}");
        assert!(description.contains("courtyard"), "{description}");
        assert!(
            description.contains("neither mode measures pad, trace or copper clearance"),
            "{description}"
        );
        let modes = &tool.input_schema["properties"]["mode"]["enum"];
        assert_eq!(modes, &json!(["anchor", "courtyard"]));
        assert_eq!(tool.input_schema["properties"]["mode"]["default"], "anchor");
    }
}

/// `copy_routing_pattern` declares all six coordinates required and defaulted
/// each to 0.0. Omitting all six was harmless — the source box collapsed to a
/// point and matched nothing — but omitting only the destination silently
/// duplicated the whole source region onto the board origin and wrote it,
/// reporting `{"copied": N}` (#218).
#[cfg(test)]
mod required_coordinate_tests {
    use super::*;

    use serde_json::json;

    use copperpour_tool_api::test_support::test_ctx_arc as ctx;

    #[tokio::test]
    async fn every_missing_coordinate_is_refused_by_name_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("b.kicad_pcb");
        let original = "(kicad_pcb\n  (version 20250610)\n  (generator \"copperpour\")\n  \
                        (paper \"A4\")\n  (net 0 \"\")\n)\n";
        std::fs::write(&board, original).unwrap();

        let all = [
            ("src_x1", 1.0),
            ("src_y1", 2.0),
            ("src_x2", 3.0),
            ("src_y2", 4.0),
            ("dest_x", 5.0),
            ("dest_y", 6.0),
        ];
        let def = copy_routing_pattern_tool();

        // Leave out exactly one each time: the partial omission is the case
        // that used to write.
        for (omitted, _) in all {
            let mut args = json!({ "board": board.display().to_string() });
            for (key, value) in all {
                if key != omitted {
                    args[key] = json!(value);
                }
            }
            let result = (def.handler)(&args, ctx()).await.expect("no anyhow");
            assert!(result.is_error, "omitting {omitted} must be refused");

            let text = match result.content.first() {
                Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
                other => panic!("expected text, got {other:?}"),
            };
            let parsed: serde_json::Value = serde_json::from_str(&text).expect("json");
            assert_eq!(parsed["error"]["kind"], "invalid_argument", "{omitted}");
            assert_eq!(
                parsed["error"]["field"], omitted,
                "the refusal must name the coordinate that is missing"
            );
            assert_eq!(
                std::fs::read_to_string(&board).unwrap(),
                original,
                "a refused copy must not touch the board"
            );
        }
    }
}

/// `launch_kicad_ui` used to report `launched: true` for any successful
/// `spawn()`, including a KiCad that exited at once for lack of a display
/// (#764). `/bin/sh` stands in for KiCad and runs the `project` argument as
/// its script, so these run on Unix only.
#[cfg(all(test, unix))]
mod kicad_launch_tests {
    use crate::{test_support::MockIpcServer, tools::ServerConfig};
    use copperpour_ipc::proto::kiapi;
    use serde_json::{Value, json};
    use std::time::{Duration, Instant};

    /// What KiCad 10.0.6 prints, and its exit code, when started with
    /// `DISPLAY` and `WAYLAND_DISPLAY` unset (the issue's reproduction).
    const NO_DISPLAY: &str = "echo '00:41:31: Error: Unable to initialize GTK+, is DISPLAY set properly?' >&2; exit 255\n";

    /// Calls `launch_kicad_ui` through the served dispatch and returns the
    /// result's `isError` and text.
    async fn launch(script: &str, ipc_address: &str, arguments: Value) -> (bool, String) {
        let dir = tempfile::tempdir().unwrap();
        let fake_kicad = dir.path().join("kicad.sh");
        std::fs::write(&fake_kicad, script).unwrap();
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: "/bin/sh".into(),
            ipc_address: ipc_address.into(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();
        let mut args = json!({"project": fake_kicad.display().to_string()});
        args.as_object_mut()
            .unwrap()
            .extend(arguments.as_object().unwrap().clone());
        let result = handler
            .handle_message(json!({"jsonrpc":"2.0", "id":764,
            "method":"tools/call", "params":{"name":"launch_kicad_ui","arguments":args}}))
            .await
            .unwrap()
            .result
            .unwrap();
        (
            result["isError"].as_bool().unwrap_or(false),
            result["content"][0]["text"].as_str().unwrap().to_string(),
        )
    }

    /// A KiCad endpoint that answers every request after `delay`.
    fn ping_answered(delay: Duration) -> MockIpcServer {
        MockIpcServer::spawn("launch-kicad", move |_| {
            std::thread::sleep(delay);
            kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsOk as i32,
                    error_message: String::new(),
                }),
                header: None,
                message: None,
            }
        })
    }

    const NOBODY: &str = "inproc://copperpour-core-764-nobody-listens";

    fn assert_reports_the_exit(text: &str) {
        let body: Value = serde_json::from_str(text).expect("structured error JSON");
        assert_eq!(body["error"]["kind"], "editor_unavailable", "{body}");
        assert_eq!(body["error"]["editor"], "kicad", "{body}");
        let message = body["message"].as_str().unwrap();
        assert_eq!(body["error"]["reason"], message, "{body}");
        assert!(
            message.starts_with("KiCAD exited during startup")
                && message.contains("255")
                // The server's own lack of a display may follow it.
                && message.contains("Error: Unable to initialize GTK+, is DISPLAY set properly?"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn kicad_that_exits_on_startup_is_not_launched() {
        let (is_error, text) = launch(NO_DISPLAY, NOBODY, json!({"wait_ready": false})).await;
        assert!(is_error, "{text}");
        assert_reports_the_exit(&text);
    }

    /// The wait used to run to its timeout and then suggest a retry.
    #[tokio::test]
    async fn waiting_for_ipc_ends_when_kicad_exits() {
        let started = Instant::now();
        let (is_error, text) = launch(
            NO_DISPLAY,
            NOBODY,
            json!({"wait_ready": true, "timeout_seconds": 30}),
        )
        .await;
        assert!(is_error, "{text}");
        assert_reports_the_exit(&text);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "waited out the timeout"
        );
    }

    /// The first ping goes out at 0.5 s and is answered at 2.5 s; KiCad
    /// exits at 1 s, while that ping is still in flight.
    #[tokio::test]
    async fn kicad_that_exits_during_a_ping_is_not_ready() {
        let slow = ping_answered(Duration::from_secs(2));
        let (is_error, text) = launch(
            "sleep 1; echo 'Segmentation fault' >&2; exit 139\n",
            slow.address(),
            json!({"wait_ready": true, "timeout_seconds": 30}),
        )
        .await;
        assert!(is_error, "{text}");
        let body: Value = serde_json::from_str(&text).expect("structured error JSON");
        assert_eq!(body["error"]["kind"], "editor_unavailable", "{body}");
        assert_eq!(body["error"]["editor"], "kicad", "{body}");
        let message = body["message"].as_str().unwrap();
        assert_eq!(body["error"]["reason"], message, "{body}");
        assert!(
            message.starts_with("KiCAD exited during startup")
                && message.contains("139")
                && message.contains("Segmentation fault"),
            "{body}"
        );
        // Let the abandoned ping finish, or the runtime waits out its receive
        // timeout on shutdown.
        tokio::time::sleep(Duration::from_secs(2)).await;
        drop(slow);
    }

    #[tokio::test]
    async fn kicad_still_running_after_the_window_is_launched() {
        let (is_error, text) = launch("sleep 3\n", NOBODY, json!({"wait_ready": false})).await;
        assert!(!is_error, "{text}");
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({"launched": true, "ipc_ready": null})
        );
    }

    /// Issue #32: starting Copperpour before KiCad leaves the startup endpoint
    /// unresolved. `launch_kicad_ui(wait_ready: true)` must reset any prior
    /// unresolved-probe backoff and re-probe during its poll loop so it
    /// observes the socket created by the launched KiCad.
    #[tokio::test]
    async fn launch_kicad_ui_wait_ready_observes_endpoint_created_after_launch() {
        let dir = tempfile::tempdir().unwrap();
        let kicad_dir = dir.path().join("kicad");
        std::fs::create_dir_all(&kicad_dir).unwrap();
        let fake_kicad = dir.path().join("kicad.sh");
        std::fs::write(&fake_kicad, "sleep 10\n").unwrap();

        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: "/bin/sh".into(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();
        handler.enable_ipc_rediscovery();
        handler.set_ipc_kicad_dir_for_test(kicad_dir.clone());

        // KiCad is not running yet: the endpoint is unresolved before launch.
        let pre = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 31,
                "method": "tools/call",
                "params": {"name": "check_kicad_ui", "arguments": {}}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let pre_body: Value =
            serde_json::from_str(pre["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(pre_body["ipc_responsive"], false, "{pre_body}");

        let socket_addr = format!("ipc://{}", kicad_dir.join("api.sock").display());
        // Bind after the first 500 ms poll misses so the test proves the loop
        // re-probes across iterations rather than succeeding on the first tick.
        let server_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            MockIpcServer::spawn_at(socket_addr, |_| kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsOk as i32,
                    error_message: String::new(),
                }),
                header: None,
                message: None,
            })
        });

        let result = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 32,
                "method": "tools/call",
                "params": {
                    "name": "launch_kicad_ui",
                    "arguments": {
                        "project": fake_kicad.display().to_string(),
                        "wait_ready": true,
                        "timeout_seconds": 3
                    }
                }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let server = server_task.await.unwrap();
        drop(server);

        assert!(!is_error, "{text}");
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["launched"], true, "{body}");
        assert_eq!(body["ipc_ready"], true, "{body}");
    }

    /// Explicit `ipc_address` stays authoritative in `launch_kicad_ui`: with
    /// rediscovery off, a live socket in the discovery directory is never
    /// substituted for the configured endpoint (#32).
    #[tokio::test]
    async fn launch_kicad_ui_wait_ready_preserves_explicit_ipc_address() {
        let dir = tempfile::tempdir().unwrap();
        let kicad_dir = dir.path().join("kicad");
        std::fs::create_dir_all(&kicad_dir).unwrap();
        let fake_kicad = dir.path().join("kicad.sh");
        std::fs::write(&fake_kicad, "sleep 5\n").unwrap();

        let socket_addr = format!("ipc://{}", kicad_dir.join("api.sock").display());
        let _discovered = MockIpcServer::spawn_at(socket_addr, |_| kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: None,
        });

        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: "/bin/sh".into(),
            ipc_address: NOBODY.into(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();
        handler.set_ipc_kicad_dir_for_test(kicad_dir);

        let result = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 33,
                "method": "tools/call",
                "params": {
                    "name": "launch_kicad_ui",
                    "arguments": {
                        "project": fake_kicad.display().to_string(),
                        "wait_ready": true,
                        "timeout_seconds": 1
                    }
                }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(!is_error, "{text}");
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["launched"], true, "{body}");
        assert_eq!(body["ipc_ready"], false, "{body}");
    }

    /// KiCad up for the whole wait and still `AS_NOT_READY` is most likely
    /// held by a dialog; one nobody answers for is not (#225).
    #[tokio::test]
    async fn only_a_kicad_not_ready_for_the_whole_wait_is_blamed_on_a_dialog() {
        let not_ready = MockIpcServer::not_ready("launch-kicad-ui");
        for (address, note) in [
            (not_ready.address(), crate::tools::NOT_READY_NOTE),
            (
                NOBODY,
                "KiCAD launched but IPC not yet responsive within timeout",
            ),
        ] {
            let (is_error, text) = launch(
                "sleep 3\n",
                address,
                json!({"wait_ready": true, "timeout_seconds": 1}),
            )
            .await;
            assert!(!is_error, "{text}");
            let body: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(body["ipc_ready"], false, "{body}");
            assert_eq!(body["note"], note, "{body}");
        }
    }

    /// The display reaches KiCad, and the no-display hint is left out.
    /// macOS refuses `display`.
    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn kicad_starts_on_the_requested_display() {
        let (is_error, text) = launch(
            "echo \"DISPLAY=$DISPLAY\" >&2; exit 1\n",
            NOBODY,
            json!({"wait_ready": false, "display": ":42"}),
        )
        .await;
        assert!(is_error, "{text}");
        let body: Value = serde_json::from_str(&text).expect("structured error JSON");
        assert_eq!(body["error"]["kind"], "editor_unavailable", "{body}");
        assert_eq!(body["error"]["editor"], "kicad", "{body}");
        let message = body["message"].as_str().unwrap();
        assert_eq!(body["error"]["reason"], message, "{body}");
        assert!(message.ends_with("DISPLAY=:42"), "{body}");
    }

    #[tokio::test]
    async fn a_display_that_is_not_an_x_display_name_is_refused() {
        for display in [
            "",
            "wayland-0",
            ":",
            ":0.",
            "localhost:0",
            "evil.example:0",
            "unix:",
        ] {
            let (is_error, text) = launch(
                "echo started >&2; exit 1\n",
                NOBODY,
                json!({"wait_ready": false, "display": display}),
            )
            .await;
            assert!(is_error, "{text}");
            let body: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], "display", "{body}");
        }
    }

    #[tokio::test]
    async fn kicad_that_answers_ipc_is_ready() {
        let kicad = ping_answered(Duration::ZERO);
        let (is_error, text) = launch(
            "sleep 3\n",
            kicad.address(),
            json!({"wait_ready": true, "timeout_seconds": 10}),
        )
        .await;
        assert!(!is_error, "{text}");
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({"launched": true, "ipc_ready": true})
        );
    }
}

/// `open_board` (#23). A `sh` script stands in for KiCad's PCB editor: it
/// marks the board `.started` and runs until the test marks it `.done`.
#[cfg(all(test, unix))]
mod open_board_tests {
    use super::{
        EndpointSeen, Looking, OpenBoardCall, handle_open_board, look_for_board, open_board,
    };

    use crate::router::ToolRouter;
    use crate::test_support::write_executable_script;
    use crate::test_support::{MockIpcServer, resolved_dir};
    use crate::tools::pcb_board::board_mock::{
        board_document, spawn_kicad_holding_board, spawn_kicad_holding_board_refusing,
    };
    use crate::tools::{ServerConfig, ToolContext};
    use copperpour_ipc::proto::kiapi;
    use serde_json::{Value, json};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    /// It writes the path it was given to `<board>.started`, a line per start,
    /// and ends when the test marks the board done or removes it.
    const EDITOR: &str = "#!/bin/sh\nprintf '%s\\n' \"$1\" >> \"$1.started\"\n\
                          while [ -e \"$1\" ] && [ ! -e \"$1.done\" ]; do sleep 0.05; done\n";

    /// A board in a directory of its own, the KiCad install beside it: a
    /// `kicad` to resolve and the PCB editor `script`.
    struct Fixture {
        _dir: tempfile::TempDir,
        board: PathBuf,
        kicad: PathBuf,
    }

    impl Fixture {
        fn new(script: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = resolved_dir(dir.path());
            let board = root.join("my board.kicad_pcb");
            std::fs::write(&board, "(kicad_pcb)\n").unwrap();
            let bin = root.join("bin");
            std::fs::create_dir(&bin).unwrap();
            let kicad = bin.join("kicad");
            std::fs::write(&kicad, "").unwrap();
            write_executable_script(&bin.join("pcbnew"), script);
            Fixture {
                _dir: dir,
                board,
                kicad,
            }
        }

        fn ctx(&self, ipc_address: &str) -> ToolContext {
            ToolContext::new(
                ServerConfig {
                    kicad_binary: self.kicad.display().to_string(),
                    ipc_address: ipc_address.to_string(),
                    ..ServerConfig::default()
                },
                Arc::new(ToolRouter::empty()),
            )
        }

        fn marker(&self, suffix: &str) -> PathBuf {
            PathBuf::from(format!("{}.{suffix}", self.board.display()))
        }

        fn editor_started(&self) -> bool {
            self.marker("started").exists()
        }

        /// How many editors were started on the board.
        fn editors_started(&self) -> usize {
            std::fs::read_to_string(self.marker("started"))
                .map(|text| text.lines().count())
                .unwrap_or(0)
        }

        async fn open(&self, ctx: &ToolContext, arguments: Value) -> (bool, String) {
            let mut args = json!({ "board": self.board });
            args.as_object_mut()
                .unwrap()
                .extend(arguments.as_object().unwrap().clone());
            let result = handle_open_board(&args, ctx).await.unwrap();
            (result.is_error, text_of(&result))
        }

        fn rediscovering_ctx(&self) -> ToolContext {
            let ctx = self.ctx("");
            ctx.enable_ipc_rediscovery();
            ctx
        }

        /// As the served tool does with rediscovery on, looking at
        /// `addresses` instead of the sockets on this machine.
        async fn open_at(&self, addresses: Vec<String>, arguments: Value) -> (bool, String) {
            self.open_with(&self.rediscovering_ctx(), addresses, arguments)
                .await
        }

        async fn open_with(
            &self,
            ctx: &ToolContext,
            addresses: Vec<String>,
            arguments: Value,
        ) -> (bool, String) {
            self.open_looking(ctx, move || addresses.clone(), arguments)
                .await
        }

        /// As [`Self::open_with`], with the endpoints of each look from
        /// `endpoints`.
        async fn open_looking(
            &self,
            ctx: &ToolContext,
            endpoints: impl Fn() -> Vec<String> + Send + Sync + 'static,
            arguments: Value,
        ) -> (bool, String) {
            let mut args = json!({ "board": self.board });
            args.as_object_mut()
                .unwrap()
                .extend(arguments.as_object().unwrap().clone());
            let looking = Looking {
                endpoints: Box::new(endpoints),
                unreachable_editor: None,
            };
            let result = open_board(&args, ctx, looking).await.unwrap();
            (result.is_error, text_of(&result))
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::write(self.marker("done"), "");
        }
    }

    fn reply(
        status: kiapi::common::ApiStatusCode,
        error: &str,
        message: Option<prost_types::Any>,
    ) -> kiapi::common::ApiResponse {
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: status as i32,
                error_message: error.to_string(),
            }),
            header: None,
            message,
        }
    }

    /// A KiCad Project Manager: it answers the Ping and has no handler for
    /// `GetOpenDocuments`, as KiCad 10.0.6 answers on its `api.sock` (#87).
    fn project_manager() -> MockIpcServer {
        MockIpcServer::spawn("open-board-manager", |request| {
            let command = request.message.expect("a command");
            if command.type_url.ends_with("GetOpenDocuments") {
                reply(
                    kiapi::common::ApiStatusCode::AsUnhandled,
                    "no handler available for request of type \
                     kiapi.common.commands.GetOpenDocuments",
                    None,
                )
            } else {
                reply(kiapi::common::ApiStatusCode::AsOk, "", None)
            }
        })
    }

    /// A PCB editor holding `board`, at `address`.
    fn editor_at(address: String, board: &Path) -> MockIpcServer {
        let documents = vec![board_document(&board.to_string_lossy())];
        MockIpcServer::spawn_at(address, move |request| {
            let command = request.message.expect("a command");
            let message = command.type_url.ends_with("GetOpenDocuments").then(|| {
                copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetOpenDocumentsResponse {
                        documents: documents.clone(),
                    },
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                )
            });
            reply(kiapi::common::ApiStatusCode::AsOk, "", message)
        })
    }

    fn unused_address(purpose: &str) -> String {
        format!(
            "inproc://copperpour-core-open-board-{}-{purpose}",
            std::process::id()
        )
    }

    fn body(text: &str) -> Value {
        serde_json::from_str(text).unwrap_or_else(|_| panic!("not JSON: {text}"))
    }

    fn text_of(result: &crate::mcp::protocol::CallToolResult) -> String {
        copperpour_tool_api::test_support::result_text(result).to_owned()
    }

    #[tokio::test]
    async fn a_path_that_is_not_a_board_is_refused_before_anything_starts() {
        let fixture = Fixture::new(EDITOR);
        let ctx = fixture.ctx("");
        let schematic = fixture.board.with_extension("kicad_sch");
        std::fs::write(&schematic, "").unwrap();
        let directory = fixture.board.with_file_name("folder.kicad_pcb");
        std::fs::create_dir(&directory).unwrap();
        let missing = fixture.board.with_file_name("missing.kicad_pcb");
        for (path, kind) in [
            (&schematic, "invalid_argument"),
            (&directory, "invalid_argument"),
            (&missing, "file_not_found"),
        ] {
            let result = handle_open_board(&json!({ "board": path }), &ctx)
                .await
                .unwrap();
            assert!(result.is_error);
            let text = text_of(&result);
            assert_eq!(body(&text)["error"]["kind"], kind, "{text}");
        }
        assert!(!fixture.editor_started());
    }

    #[tokio::test]
    async fn an_endpoint_already_holding_the_board_is_used_and_no_editor_starts() {
        let fixture = Fixture::new(EDITOR);
        let kicad = spawn_kicad_holding_board(&fixture.board, |_| None);
        let ctx = fixture.ctx(kicad.address());
        let (is_error, text) = fixture.open(&ctx, json!({})).await;
        assert!(!is_error, "{text}");
        let answer = body(&text);
        assert_eq!(answer["requested_open"], true, "{answer}");
        assert_eq!(answer["launched"], false, "{answer}");
        assert_eq!(answer["ipc_address"], kicad.address(), "{answer}");
        assert!(!fixture.editor_started());
        assert!(ctx.board_session.was_observed_live(&fixture.board));
    }

    /// An editor started now would serve a socket of its own, which a
    /// configured address never follows.
    #[tokio::test]
    async fn a_configured_endpoint_answering_without_the_board_starts_no_editor() {
        let fixture = Fixture::new(EDITOR);
        let other = fixture.board.with_file_name("other.kicad_pcb");
        std::fs::write(&other, "").unwrap();
        let other_editor = spawn_kicad_holding_board(&other, |_| None);
        let manager = project_manager();
        for kicad in [&manager, &other_editor] {
            let ctx = fixture.ctx(kicad.address());
            let (is_error, text) = fixture.open(&ctx, json!({})).await;
            assert!(is_error, "{text}");
            let refusal = body(&text);
            assert_eq!(refusal["error"]["kind"], "editor_unavailable", "{refusal}");
            assert!(
                refusal["message"]
                    .as_str()
                    .unwrap()
                    .contains("answers without"),
                "{refusal}"
            );
            assert!(!fixture.editor_started(), "{text}");
        }
    }

    /// A configured endpoint other than KiCad's own socket is one no editor
    /// started now would serve.
    #[tokio::test]
    async fn a_configured_endpoint_kicad_never_binds_starts_no_editor() {
        let fixture = Fixture::new(EDITOR);
        let ctx = fixture.ctx(&unused_address("configured-elsewhere"));
        let (is_error, text) = fixture.open(&ctx, json!({})).await;
        assert!(is_error, "{text}");
        let refusal = body(&text);
        assert_eq!(refusal["error"]["kind"], "editor_unavailable", "{refusal}");
        assert!(
            refusal["message"]
                .as_str()
                .unwrap()
                .contains("is not the socket KiCad binds"),
            "{refusal}"
        );
        assert!(!fixture.editor_started(), "{text}");
    }

    /// AS_NOT_READY is a KiCad behind a dialog or still loading, which may
    /// hold the board.
    #[tokio::test]
    async fn a_kicad_that_is_not_ready_starts_no_editor() {
        let fixture = Fixture::new(EDITOR);
        let kicad = MockIpcServer::not_ready("open-board-not-ready");
        let (is_error, text) = fixture
            .open_at(
                vec![kicad.address().to_string()],
                json!({ "timeout_seconds": 1 }),
            )
            .await;
        assert!(!is_error, "{text}");
        let answer = body(&text);
        assert_eq!(answer["timed_out"], true, "{answer}");
        assert_eq!(answer["launched"], false, "{answer}");
        assert_eq!(answer["note"], crate::tools::NOT_READY_NOTE, "{answer}");
        assert!(!fixture.editor_started());
    }

    /// KiCad's lock with no endpoint reporting the board is a KiCad out of
    /// reach holding it, or a lock left behind.
    #[tokio::test]
    async fn a_locked_board_no_endpoint_reports_starts_no_editor() {
        let fixture = Fixture::new(EDITOR);
        let lock = copperpour_sexp::writer::kicad_editor_lock_path(&fixture.board).unwrap();
        std::fs::write(&lock, "").unwrap();
        let (is_error, text) = fixture
            .open_at(vec![unused_address("locked")], json!({}))
            .await;
        assert!(is_error, "{text}");
        let refusal = body(&text);
        assert_eq!(refusal["error"]["kind"], "conflict", "{refusal}");
        assert_eq!(
            refusal["error"]["paths"],
            json!([lock.display().to_string()]),
            "{refusal}"
        );
        assert!(!fixture.editor_started(), "{text}");
    }

    /// A lock that cannot be checked may be a KiCad's, so it refuses as one
    /// that is present does.
    #[test]
    fn a_lock_that_cannot_be_checked_refuses_as_a_present_one() {
        let board = Path::new("/boards/a.kicad_pcb");
        let lock = copperpour_sexp::writer::kicad_editor_lock_path(board).unwrap();
        let observed = crate::tools::live_board::editor_lock_with(board, |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "denied",
            ))
        });
        let refusal = call(board, "/boards/a.kicad_pcb")
            .locked(&[], observed)
            .expect("a lock that cannot be checked refuses");
        assert!(refusal.is_error);
        let refusal = body(&text_of(&refusal));
        assert_eq!(refusal["error"]["kind"], "conflict", "{refusal}");
        assert_eq!(
            refusal["error"]["paths"],
            json!([lock.display().to_string()]),
            "{refusal}"
        );
        assert!(
            refusal["message"]
                .as_str()
                .unwrap()
                .contains("could not be checked (denied)"),
            "{refusal}"
        );
    }

    #[tokio::test]
    async fn a_started_editor_is_used_once_it_reports_the_board() {
        let fixture = Fixture::new(EDITOR);
        let address = unused_address("started-editor");
        let started = fixture.marker("started");
        let board = fixture.board.clone();
        let editor = std::thread::spawn({
            let address = address.clone();
            move || {
                let given_up = std::time::Instant::now() + Duration::from_secs(30);
                while !started.exists() && std::time::Instant::now() < given_up {
                    std::thread::sleep(Duration::from_millis(20));
                }
                editor_at(address, &board)
            }
        });
        let (is_error, text) = fixture
            .open_at(vec![address.clone()], json!({ "timeout_seconds": 20 }))
            .await;
        drop(editor.join().unwrap());
        assert!(!is_error, "{text}");
        let answer = body(&text);
        assert_eq!(answer["requested_open"], true, "{answer}");
        assert_eq!(answer["launched"], true, "{answer}");
        assert_eq!(answer["ipc_address"], address, "{answer}");
        assert_eq!(answer["timed_out"], false, "{answer}");
    }

    #[tokio::test]
    async fn an_editor_that_exits_during_startup_is_reported() {
        let fixture = Fixture::new("#!/bin/sh\necho 'pcbnew: cannot open the board' >&2\nexit 3\n");
        let (is_error, text) = fixture
            .open_at(vec![unused_address("exits")], json!({}))
            .await;
        assert!(is_error, "{text}");
        let refusal = body(&text);
        assert_eq!(refusal["error"]["kind"], "editor_unavailable", "{refusal}");
        assert_eq!(refusal["error"]["editor"], "pcb", "{refusal}");
        let message = refusal["message"].as_str().unwrap();
        assert_eq!(refusal["error"]["reason"], message, "{refusal}");
        assert!(
            message.starts_with("KiCad's PCB editor exited during startup")
                && message.contains("pcbnew: cannot open the board"),
            "{refusal}"
        );
    }

    /// An editor that exits while a look waits on an endpoint is reported
    /// then, with its stderr, not as a timeout at the deadline.
    #[tokio::test]
    async fn an_editor_that_exits_during_a_look_is_reported() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        // It outlives the first watch, so it exits during the look after it.
        let fixture = Fixture::new(
            "#!/bin/sh\nprintf '%s\\n' \"$1\" >> \"$1.started\"\nsleep 1\n\
             echo 'pcbnew: lost the display' >&2\nexit 3\n",
        );
        let answered = Arc::new(AtomicBool::new(false));
        let slow = MockIpcServer::spawn("open-board-slow-look", {
            let answered = Arc::clone(&answered);
            move |_| {
                std::thread::sleep(Duration::from_secs(4));
                answered.store(true, Ordering::SeqCst);
                reply(kiapi::common::ApiStatusCode::AsNotReady, "busy", None)
            }
        });
        // Nothing answers before the editor starts; after, an endpoint
        // answers only past the deadline.
        let looks = AtomicUsize::new(0);
        let before = unused_address("exits-during-a-look");
        let after = slow.address().to_string();
        let (is_error, text) = fixture
            .open_looking(
                &fixture.rediscovering_ctx(),
                move || match looks.fetch_add(1, Ordering::SeqCst) {
                    0 => vec![before.clone()],
                    _ => vec![after.clone()],
                },
                json!({ "timeout_seconds": 3 }),
            )
            .await;
        assert!(is_error, "{text}");
        let refusal = body(&text);
        assert_eq!(refusal["error"]["kind"], "editor_unavailable", "{refusal}");
        assert_eq!(refusal["error"]["editor"], "pcb", "{refusal}");
        let message = refusal["message"].as_str().unwrap();
        assert_eq!(refusal["error"]["reason"], message, "{refusal}");
        assert!(
            message.starts_with("KiCad's PCB editor exited during startup")
                && message.contains("pcbnew: lost the display"),
            "{refusal}"
        );
        while !answered.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(slow);
    }

    #[tokio::test]
    async fn no_endpoint_reporting_the_board_in_time_is_a_timeout_with_a_note() {
        let fixture = Fixture::new(EDITOR);
        let (is_error, text) = fixture
            .open_at(
                vec![unused_address("nobody")],
                json!({ "timeout_seconds": 1 }),
            )
            .await;
        assert!(!is_error, "{text}");
        let answer = body(&text);
        assert_eq!(answer["requested_open"], false, "{answer}");
        assert_eq!(answer["launched"], true, "{answer}");
        assert_eq!(answer["timed_out"], true, "{answer}");
        assert!(answer["note"].as_str().unwrap().contains("api-<pid>.sock"));
        assert!(fixture.editor_started());
    }

    #[tokio::test]
    async fn open_board_launches_after_a_previous_editor_disconnects_during_a_probe() {
        let fixture = Fixture::new(EDITOR);
        let kicad_dir = fixture.board.parent().unwrap().join("kicad");
        std::fs::create_dir(&kicad_dir).unwrap();
        let address = format!("ipc://{}", kicad_dir.join("api.sock").display());
        let _previous = MockIpcServer::spawn_at_with_optional_reply(address.clone(), |request| {
            assert!(request.message.unwrap().type_url.ends_with(".Ping"));
            None
        });
        let handler = crate::test_handler(ServerConfig {
            kicad_binary: fixture.kicad.display().to_string(),
            eager_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        handler.enable_ipc_rediscovery();
        handler.set_ipc_kicad_dir_for_test(kicad_dir);
        let started = fixture.marker("started");
        let board = fixture.board.clone();
        let editor = std::thread::spawn({
            let address = address.clone();
            move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(6);
                while !started.exists() && std::time::Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                }
                started.exists().then(|| editor_at(address, &board))
            }
        });
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {
                    "name": "open_board",
                    "arguments": { "board": fixture.board, "timeout_seconds": 5 }
                }
            }))
            .await
            .unwrap();
        let replacement = editor.join().unwrap();
        let result = response.result.unwrap();
        assert_eq!(result["isError"], false, "{result}");
        let answer = body(result["content"][0]["text"].as_str().unwrap());
        assert_eq!(answer["launched"], true, "{answer}");
        assert_eq!(answer["requested_open"], true, "{answer}");
        assert_eq!(answer["ipc_address"], address, "{answer}");
        assert_eq!(answer["timed_out"], false, "{answer}");
        assert_eq!(fixture.editors_started(), 1);
        assert!(replacement.is_some());
    }

    /// A KiCad slower than the deadline may hold the board, so no editor is
    /// started on it.
    #[tokio::test]
    async fn an_endpoint_slower_than_the_deadline_starts_no_editor() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let fixture = Fixture::new(EDITOR);
        let answered = Arc::new(AtomicBool::new(false));
        let busy = MockIpcServer::spawn("open-board-busy", {
            let answered = Arc::clone(&answered);
            move |_| {
                std::thread::sleep(Duration::from_secs(2));
                answered.store(true, Ordering::SeqCst);
                reply(kiapi::common::ApiStatusCode::AsNotReady, "busy", None)
            }
        });
        let ctx = fixture.ctx(busy.address());
        let (is_error, text) = fixture.open(&ctx, json!({ "timeout_seconds": 1 })).await;
        assert!(!is_error, "{text}");
        let answer = body(&text);
        assert_eq!(answer["timed_out"], true, "{answer}");
        assert_eq!(answer["launched"], false, "{answer}");
        assert!(answer["note"].as_str().unwrap().contains("no clear answer"));
        assert!(!fixture.editor_started());
        // The look still waits on its Ping; a mock gone before it answers
        // would hold the runtime's shutdown for the client's reply timeout.
        while !answered.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(busy);
    }

    /// The endpoints are looked at together: one still answering at the
    /// deadline does not keep the one holding the board from being found.
    #[tokio::test]
    async fn an_endpoint_still_answering_does_not_hide_the_holder() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let fixture = Fixture::new(EDITOR);
        let answered = Arc::new(AtomicBool::new(false));
        let busy = MockIpcServer::spawn("open-board-slow", {
            let answered = Arc::clone(&answered);
            move |_| {
                std::thread::sleep(Duration::from_secs(4));
                answered.store(true, Ordering::SeqCst);
                reply(kiapi::common::ApiStatusCode::AsNotReady, "busy", None)
            }
        });
        let holder = spawn_kicad_holding_board(&fixture.board, |_| None);
        let (is_error, text) = fixture
            .open_at(
                vec![busy.address().to_string(), holder.address().to_string()],
                json!({ "timeout_seconds": 10 }),
            )
            .await;
        assert!(!is_error, "{text}");
        let answer = body(&text);
        assert_eq!(answer["requested_open"], true, "{answer}");
        assert_eq!(answer["ipc_address"], holder.address(), "{answer}");
        assert_eq!(answer["endpoints"][0]["error"], "no answer yet", "{answer}");
        // A poll after the holder answered, not the slow one's 4 s.
        assert!(answer["elapsed_ms"].as_u64().unwrap() < 3000, "{answer}");
        assert!(!fixture.editor_started());
        while !answered.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(busy);
    }

    /// A Ping answered with an error status, as a timed-out or malformed
    /// reply, is no answer about the board: no editor is started.
    #[tokio::test]
    async fn a_ping_answered_with_an_error_starts_no_editor() {
        let fixture = Fixture::new(EDITOR);
        let kicad = MockIpcServer::spawn("open-board-busy-ping", |_| {
            reply(kiapi::common::ApiStatusCode::AsBusy, "busy", None)
        });
        let (is_error, text) = fixture
            .open_at(
                vec![kicad.address().to_string()],
                json!({ "timeout_seconds": 1 }),
            )
            .await;
        assert!(!is_error, "{text}");
        let answer = body(&text);
        assert_eq!(answer["timed_out"], true, "{answer}");
        assert_eq!(answer["launched"], false, "{answer}");
        assert!(answer["note"].as_str().unwrap().contains("no clear answer"));
        assert!(!fixture.editor_started());
    }

    /// An open-document list that does not parse is no answer either.
    #[tokio::test]
    async fn a_document_list_that_does_not_parse_starts_no_editor() {
        let fixture = Fixture::new(EDITOR);
        let kicad = MockIpcServer::spawn("open-board-garbled", |request| {
            let command = request.message.expect("a command");
            let message =
                command
                    .type_url
                    .ends_with("GetOpenDocuments")
                    .then(|| prost_types::Any {
                        type_url: "type.googleapis.com/kiapi.common.commands.Unknown".to_string(),
                        value: vec![1, 2, 3],
                    });
            reply(kiapi::common::ApiStatusCode::AsOk, "", message)
        });
        let (is_error, text) = fixture
            .open_at(
                vec![kicad.address().to_string()],
                json!({ "timeout_seconds": 1 }),
            )
            .await;
        assert!(!is_error, "{text}");
        let answer = body(&text);
        assert_eq!(answer["timed_out"], true, "{answer}");
        assert_eq!(answer["launched"], false, "{answer}");
        assert!(!fixture.editor_started());
    }

    /// The editor gets the resolved path, as the lock checks resolve it.
    #[tokio::test]
    async fn the_editor_is_given_the_resolved_path() {
        let fixture = Fixture::new(EDITOR);
        let spelled = fixture
            .board
            .parent()
            .unwrap()
            .join("bin")
            .join("..")
            .join(fixture.board.file_name().unwrap());
        let (_, text) = fixture
            .open_at(
                vec![unused_address("resolved")],
                json!({ "board": spelled, "timeout_seconds": 1 }),
            )
            .await;
        let given = std::fs::read_to_string(fixture.marker("started")).unwrap();
        assert_eq!(
            given.trim_end(),
            fixture.board.display().to_string(),
            "{text}"
        );
    }

    /// The board in the list is not enough to use an endpoint: a read of it
    /// must succeed too. Nor is it nothing: KiCad has the board, so no second
    /// editor is started while the read is refused, as during a zone refill.
    #[tokio::test]
    async fn an_endpoint_listing_the_board_but_serving_no_read_starts_no_editor() {
        let fixture = Fixture::new(EDITOR);
        let kicad = spawn_kicad_holding_board_refusing(
            &fixture.board,
            vec![kiapi::common::types::KiCadObjectType::KotPcbDimension],
            |_| None,
        );
        let board = fixture.board.clone();
        let address = kicad.address().to_string();
        let seen = tokio::task::spawn_blocking(move || look_for_board(&board, &address))
            .await
            .unwrap();
        assert!(seen.responsive && seen.listed && !seen.holds_board);
        assert!(seen.undecided());

        let (is_error, text) = fixture
            .open_at(
                vec![kicad.address().to_string()],
                json!({ "timeout_seconds": 1 }),
            )
            .await;
        assert!(!is_error, "{text}");
        let answer = body(&text);
        assert_eq!(answer["timed_out"], true, "{answer}");
        assert_eq!(answer["launched"], false, "{answer}");
        assert!(answer["note"].as_str().unwrap().contains("lists the board"));
        assert!(!fixture.editor_started());
    }

    /// Two calls at once: the second waits for the first, then finds the
    /// editor it started, so only one is started.
    #[tokio::test]
    async fn two_calls_at_once_start_one_editor() {
        let fixture = Fixture::new(EDITOR);
        let address = unused_address("two-calls");
        let started = fixture.marker("started");
        let board = fixture.board.clone();
        let editor = std::thread::spawn({
            let address = address.clone();
            move || {
                let given_up = std::time::Instant::now() + Duration::from_secs(30);
                while !started.exists() && std::time::Instant::now() < given_up {
                    std::thread::sleep(Duration::from_millis(20));
                }
                editor_at(address, &board)
            }
        });
        let ctx = fixture.rediscovering_ctx();
        let arguments = json!({ "timeout_seconds": 20 });
        let (first, second) = tokio::join!(
            fixture.open_with(&ctx, vec![address.clone()], arguments.clone()),
            fixture.open_with(&ctx, vec![address.clone()], arguments.clone()),
        );
        drop(editor.join().unwrap());
        let launched: Vec<bool> = [first, second]
            .iter()
            .map(|(is_error, text)| {
                assert!(!is_error, "{text}");
                let answer = body(text);
                assert_eq!(answer["requested_open"], true, "{answer}");
                answer["launched"].as_bool().unwrap()
            })
            .collect();
        assert_eq!(launched.iter().filter(|launched| **launched).count(), 1);
        assert_eq!(fixture.editors_started(), 1);
    }

    /// KiCad's own socket, however the configuration spells it, is one an
    /// editor started now would serve.
    #[test]
    fn a_configured_kicad_socket_is_known_however_it_is_spelled() {
        let default = copperpour_ipc::candidate_socket_paths()[0].clone();
        let spelled = if cfg!(windows) {
            format!("ipc://{}", default.display())
                .replace('\\', "/")
                .to_ascii_lowercase()
        } else {
            format!("ipc://{}", default.display()).replacen("/kicad/", "//kicad/", 1)
        };
        let configured = |address: &str| {
            ToolContext::new(
                ServerConfig {
                    ipc_address: address.to_string(),
                    ..ServerConfig::default()
                },
                Arc::new(ToolRouter::empty()),
            )
        };
        assert!(
            Looking::for_context(&configured(&spelled))
                .unreachable_editor
                .is_none()
        );
        assert!(
            Looking::for_context(&configured("ipc:///elsewhere/api.sock"))
                .unreachable_editor
                .is_some()
        );
    }

    #[test]
    fn same_socket_path_is_case_insensitive_only_on_windows() {
        let canonical = Path::new(r"C:\Users\Runner\AppData\Local\Temp\kicad\api.sock");
        let mixed = Path::new(r"c:/users/runner/appdata/local/temp//kicad/API.SOCK");
        let elsewhere = Path::new(r"C:\elsewhere\kicad\api.sock");

        assert!(super::same_socket_path_for(canonical, mixed, true));
        assert!(!super::same_socket_path_for(canonical, elsewhere, true));
        assert!(!super::same_socket_path_for(
            Path::new("/tmp/kicad/api.sock"),
            Path::new("/tmp/KiCad/api.sock"),
            false,
        ));
    }

    /// Through the served dispatch, as a client calls it.
    #[tokio::test]
    async fn the_served_tool_uses_an_endpoint_holding_the_board() {
        let fixture = Fixture::new(EDITOR);
        let kicad = spawn_kicad_holding_board(&fixture.board, |_| None);
        let handler = crate::test_handler(ServerConfig {
            kicad_binary: fixture.kicad.display().to_string(),
            ipc_address: kicad.address().to_string(),
            auto_load_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        let result = handler
            .handle_message(json!({"jsonrpc":"2.0", "id":23, "method":"tools/call",
                "params":{"name":"open_board","arguments":{"board": fixture.board}}}))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_ne!(result["isError"], true, "{result}");
        let answer = body(result["content"][0]["text"].as_str().unwrap());
        assert_eq!(answer["requested_open"], true, "{answer}");
        assert_eq!(answer["launched"], false, "{answer}");
        assert!(!fixture.editor_started());
    }

    fn call<'a>(board: &'a Path, shown: &'a str) -> OpenBoardCall<'a> {
        OpenBoardCall {
            board,
            shown,
            timeout_seconds: 30,
            started: std::time::Instant::now(),
        }
    }

    fn selected(ctx: &ToolContext) -> Option<String> {
        ctx.selected_ipc_endpoint.lock().unwrap().clone()
    }

    /// The Project Manager and an editor holding another board both answer
    /// the Ping, which is all detection can tell them apart by; the board
    /// each reports is what chooses.
    #[tokio::test]
    async fn the_endpoint_holding_the_board_is_chosen_among_those_that_answer() {
        let fixture = Fixture::new(EDITOR);
        let other = fixture.board.with_file_name("other.kicad_pcb");
        std::fs::write(&other, "").unwrap();
        let manager = project_manager();
        let other_editor = spawn_kicad_holding_board(&other, |_| None);
        let holder = spawn_kicad_holding_board(&fixture.board, |_| None);
        let board = fixture.board.clone();
        let addresses: Vec<String> = [&manager, &other_editor, &holder]
            .iter()
            .map(|kicad| kicad.address().to_string())
            .collect();
        let seen: Vec<EndpointSeen> = tokio::task::spawn_blocking(move || {
            addresses
                .iter()
                .map(|address| look_for_board(&board, address))
                .collect()
        })
        .await
        .unwrap();
        assert!(seen[0].responsive && !seen[0].holds_board);
        assert!(seen[0].error.as_deref().unwrap().contains("AS_UNHANDLED"));
        assert!(seen[1].responsive && !seen[1].holds_board);
        assert!(seen[2].holds_board);

        let ctx = fixture.ctx("");
        ctx.enable_ipc_rediscovery();
        let shown = fixture.board.display().to_string();
        let answer = call(&fixture.board, &shown)
            .found(&ctx, &seen, false)
            .unwrap();
        let answer = body(&text_of(&answer));
        assert_eq!(answer["ipc_address"], holder.address(), "{answer}");
        assert_eq!(answer["endpoints"].as_array().unwrap().len(), 3);
        assert_eq!(selected(&ctx).as_deref(), Some(holder.address()));
    }

    #[test]
    fn two_endpoints_holding_the_board_choose_neither() {
        let board = Path::new("/boards/a.kicad_pcb");
        let holder = |address: &str| EndpointSeen {
            address: address.to_string(),
            holds_board: true,
            listed: true,
            responsive: true,
            not_ready: false,
            unsure: false,
            answered: true,
            error: None,
        };
        let seen = [holder("ipc:///k/api.sock"), holder("ipc:///k/api-42.sock")];
        let ctx = ToolContext::new(ServerConfig::default(), Arc::new(ToolRouter::empty()));
        ctx.enable_ipc_rediscovery();
        let answer = call(board, "/boards/a.kicad_pcb")
            .found(&ctx, &seen, true)
            .unwrap();
        assert!(answer.is_error);
        let refusal = body(&text_of(&answer));
        assert_eq!(refusal["error"]["kind"], "ambiguous_target", "{refusal}");
        assert_eq!(
            refusal["error"]["target"], "/boards/a.kicad_pcb",
            "{refusal}"
        );
        assert_eq!(
            refusal["error"]["candidates"],
            json!(["ipc:///k/api.sock", "ipc:///k/api-42.sock"]),
            "{refusal}"
        );
        assert_eq!(selected(&ctx), None);
    }
}

#[cfg(test)]
#[path = "verification_error_kind_tests.rs"]
mod error_kind_tests;
