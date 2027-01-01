//! `apply_copper`: create a batch of tracks, arcs and vias on the live board,
//! and take existing ones off it, in one KiCad commit (#95).
//!
//! The plan is checked before anything is written: every length rounded to the
//! nanometre as KiCad's board reader rounds, each layer a copper layer the
//! board has, each net one the board has (never net 0, no net), no size of zero
//! or less, no drill as large as its via, no via span that is not its type's,
//! no zero-length track, no arc whose three points lie in line, and each item
//! to remove a track, arc or via the board has, not locked, named by UUID or by
//! a place that fits it alone. A dry run, the default, returns that normalized
//! plan and a `plan_revision` bound to it, to the document KiCad named for the
//! board, to the board's net table and enabled layers, and to KiCad's message
//! of each item to remove, so a renamed net or a moved old track makes the
//! revision stale. An apply needs the revision, and may name the plan by it
//! alone: the server keeps its last few dry runs' plans (#1018).
//!
//! A plan of many items can lie in a file of the project instead of in the
//! call ([`PlanFile`]): a JSON object of the same fields, held to the same input
//! schema and parsed by the same code. The revision covers the file, and an
//! apply reads it again, so that what is applied is what the dry run showed and
//! what the file still says. The answers count every item and list at most
//! `limit` of each kind.
//!
//! The dry run and the apply alike then test every item against the copper that
//! stays on the board (#1699, [`pcb_copper_check::check_planned`]): a track, arc
//! or via that would touch a pad, via, track or arc of another net is reported,
//! and an apply with any is refused before anything is sent unless the caller
//! allows it. Only contact counts; clearance, holes, zones and rule areas are
//! DRC's.
//!
//! A dry run with `drc` also runs kicad-cli's DRC on a copy of the board KiCad
//! holds with the plan carried out (#1699's second road): KiCad's text of the
//! board (`SaveDocumentToString`) without the items to remove and with each
//! planned item written as KiCad writes it, checked under the rules in the
//! project's saved files with the zones refilled, as they would be around that
//! copper, and without the schematic parity test. Each finding that names a
//! planned item is listed, the item by its label, as its UUID is the copy's
//! alone; a rule KiCad stopped recording at its limit is named, as a finding of
//! it may be missing. A gap the plan leaves between two of the board's own
//! items names no planned item, so each of the plan's nets, those of the items
//! it removes included, KiCad still reports a missing connection of is listed
//! too, and whether that list is known to be whole. The board is read under KiCad's binding and checked after
//! it is released; a DRC that cannot run is an error, as it is to `run_drc`.
//! KiCad's connectivity can move a planned item that touches copper of another
//! net onto that net as it loads the copy, unless that copper joins pads of two
//! nets (`propagateConnections`, `pcbnew/connectivity/connectivity_algo.cpp`),
//! as it does on apply, so the DRC checks that item there and the copper check
//! is what reports the contact.
//!
//! An apply is one commit plus a read-back, not an atomic transaction. KiCad
//! answers `CreateItems` per item, and its answer echoes the request: it names
//! the requested net even for an item it then stores on the net of the copper
//! it touches (recorded on KiCad 10.0.8, `tests/fixtures/issue_95_ipc.README.md`).
//! So every created item is read back by KIID after the commit, and the
//! response is built from that read-back; the same lookup must find none of the
//! removed items. If KiCad stored any item on another net, the whole batch is
//! removed again in a second commit, which puts the items it had removed back
//! from KiCad's own messages of them, and the call is refused; if KiCad created
//! only some of the items, the commit is dropped. Either way the items are then
//! looked up once more, those put back are compared in KiCad's board text too,
//! and a board that is not confirmed to be as before is reported as uncertain,
//! naming the KIIDs to inspect. So is a commit with removals whose outcome is
//! unknown.
//!
//! The commit first reads the items to remove again: another call's commit may
//! have changed one after the revision was compared, and the plan is then stale
//! too. It deletes before it creates, and KiCad stages both until `EndCommit`.
//!
//! `plan_routed_board_import` ([`routed_board_import`]) keeps its plans here
//! too. Such a plan was graded against the whole board and the project's
//! rules, so its revision covers both, and any change to them since makes the
//! apply stale. It removes nothing, and its answer counts the items instead of
//! listing them: a routed board has thousands.

use crate::hex::encode_hex;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::handler::schema_validation_error;
use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::tool;
use crate::tools::cli;
use crate::tools::footprint_graphics::point_schema;
use crate::tools::pcb_board_outline::{beyond_board_limit, board_coordinate_nm, mm_text};
use crate::tools::pcb_copper_check::{self, PlannedCheck, PlannedCopper};
use crate::tools::pcb_routing_items::{Item, Refusal, read_inside};
use crate::tools::{
    BoardAccess, BoardBinding, BoundedList, ContextInternals, ToolContext, ToolDef, extension_is,
    get_path, invalid_arg, ipc_failure_result, response_limit, with_bound_board_ipc_classified,
};
use anyhow::Context as _;
use copperpour_ipc::builders::{self, nm_to_mm, pack_any};
use copperpour_ipc::client::{IpcItemCreation, IpcOutcomeUnknown, KiCadIpcClient};
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::{IpcEnabledLayers, IpcNet};
use copperpour_sexp::paths::display_path;
use copperpour_sexp::text_bounds::unescape;
use copperpour_sexp::title_block::quote;
use copperpour_sexp::writer::{
    SexpEdit, apply_edits, block_tag, find_block_with_leading_whitespace, find_direct_child_blocks,
};
use kiapi::board::types::{BoardLayer, ViaType};
use kiapi::common::project::NetClass;
use kiapi::common::types::{Distance, DocumentSpecifier, KiCadObjectType as Kot, Vector2};
use prost::Message;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

pub(crate) mod routed_board_import;

const TRACK: &str = "kiapi.board.types.Track";
const ARC: &str = "kiapi.board.types.Arc";
const VIA: &str = "kiapi.board.types.Via";

/// The arguments that hold a plan's items.
const PLAN_FIELDS: [&str; 4] = ["tracks", "arcs", "vias", "remove"];

/// What KiCad's Edit > Undo names the batch.
const UNDO_DESCRIPTION: &str = "Apply copper";

/// What it names the second commit that removes a batch KiCad re-netted.
const ROLLBACK_DESCRIPTION: &str = "Remove apply_copper batch stored on other nets";

/// How many faults a refusal spells out before it only counts the rest.
const LISTED_FAULTS: usize = 20;

/// How far a point of a place given in `remove` may lie from the item's own.
const PLACE_TOLERANCE_NM: i64 = 1_000;

/// The largest plan file that is read: room for tens of thousands of items.
const PLAN_FILE_MIB: u64 = 8;

/// How much of the schema's reason a fault in a plan file keeps: it can quote
/// the whole value that has the wrong type.
const FAULT_REASON_CHARS: usize = 300;

pub(crate) fn tool() -> ToolDef {
    let mut track = serde_json::Map::new();
    track.insert("start".to_string(), point_schema());
    track.insert("end".to_string(), point_schema());
    track.insert(
        "width".to_string(),
        json!({ "type": "number", "exclusiveMinimum": 0, "description": "Track width in mm" }),
    );
    track.insert(
        "layer".to_string(),
        json!({ "type": "string", "description": "A copper layer the board has: F.Cu, In1.Cu … In30.Cu or B.Cu" }),
    );
    track.insert(
        "net".to_string(),
        json!({ "type": "string", "description": "Name of a net the board has" }),
    );
    let mut arc = track.clone();
    arc.insert("mid".to_string(), point_schema());
    let mut via = serde_json::Map::new();
    via.insert("position".to_string(), point_schema());
    via.insert(
        "drill".to_string(),
        json!({ "type": "number", "exclusiveMinimum": 0, "description": "Drill diameter in mm, smaller than size" }),
    );
    via.insert(
        "size".to_string(),
        json!({ "type": "number", "exclusiveMinimum": 0, "description": "Via pad diameter in mm" }),
    );
    via.insert(
        "net".to_string(),
        json!({ "type": "string", "description": "Name of a net the board has" }),
    );
    via.insert(
        "via_type".to_string(),
        json!({
            "type": "string",
            "enum": ["through", "blind", "buried", "micro"],
            "default": "through",
            "description": "through: F.Cu to B.Cu; blind: F.Cu or B.Cu to an inner layer; \
                            buried: two inner layers; micro: any two layers"
        }),
    );
    via.insert(
        "start_layer".to_string(),
        json!({ "type": "string", "description": "First copper layer the drill spans; required unless via_type is through" }),
    );
    via.insert(
        "end_layer".to_string(),
        json!({ "type": "string", "description": "Last copper layer the drill spans; required unless via_type is through" }),
    );

    tool!(
        "apply_copper",
        "Create a batch of straight tracks, arc tracks and vias on the board KiCad holds open, \
         and take the tracks, arcs and vias named in remove, by UUID or by place, off it, \
         in one KiCad commit (one undo step), without saving. A dry run, the default, checks every \
         item and returns the normalized plan (millimetres rounded to the nanometre, layers and \
         nets resolved, the items to remove as KiCad holds them) and a plan_revision; apply with \
         dry_run=false and that plan_revision as expected_plan_revision. The apply may omit \
         tracks, arcs, vias, remove and file: it then takes the plan from that dry run, which this \
         server process keeps for its last 8 dry runs, and is refused as invalid_argument before \
         anything is sent to KiCad when it does not hold it. A \
         kept plan for a different board path is refused as stale_target before contacting \
         KiCad. The plan is checked against the board again before any edit. It applies a plan of \
         plan_routed_board_import by its plan_revision the same way; that one is stale_target \
         after any change of the board, its net classes, the saved rules or text variables, and the answer \
         counts the items without listing them. A plan can lie in a \
         file instead: file names a JSON object with tracks, arcs, vias and remove, no other key, \
         in the board's directory or below. The apply reads it again: a fault in a \
         file it names is refused as in a dry run, and any other change since the dry run is \
         stale_target. The answers of a dry run and of any other apply count every item and list the \
         first limit (default 50) of tracks, arcs, vias and removed; the plan and the commit take \
         all. Refused before \
         anything is written: a net the board does not have (an empty net is refused, never bound to no \
         net), a layer that is not a copper layer of the board, a width, drill or size of zero \
         or less, a drill not smaller than its via, a via span that is not its via_type's, a \
         zero-length track, an arc whose three points coincide or lie in line, an item in remove \
         that is repeated, locked or no track, arc or via of the board, a place in remove that \
         fits no item (invalid_argument) or several (ambiguous_target with their UUIDs), an \
         empty plan, a missing or stale revision (KiCad's message of an item to remove is part \
         of it). Then the dry run and \
         the apply test every item against the copper that stays on the board: a track, arc or via that would \
         touch a pad (KiCad's own outline), via, track or arc of another net is listed in \
         copper_check, and an apply with any is refused as plan_blocked before anything is \
         sent, unless allow_copper_conflicts is true; a check that cannot complete is \
         plan_blocked. Only contact with those counts, not clearance, holes, zones, copper \
         graphic shapes or text, or rule areas, and the items of one batch are not tested \
         against each other: a dry run with drc=true checks those on a copy, or run_drc \
         after a save. With drc, the dry run also runs kicad-cli's DRC on a copy of the board \
         KiCad holds with the plan carried out, under the rules in the project's saved files, \
         zones refilled, no schematic parity; drc lists each finding that names a planned \
         item, the item by its label (planned) for its copy-only UUID, and names in \
         rules_at_kicad_limit each rule KiCad stopped recording, whose findings may be \
         missing; drc.open_nets lists each net of the plan, those of the items it removes \
         included, that would still be missing connections, and is whole only when \
         open_nets_complete is true; drc.nets_opened lists each other net that would miss more \
         connections than the board does as it is, as when new copper cuts its pour, and is \
         whole only when nets_opened_complete is true. KiCad can move an item touching another \
         net's copper onto that net and check it there, so that contact is copper_check's; pads \
         keep their net, so open_nets has every gap between two pads. A DRC that cannot run \
         fails the call. KiCad answers per item \
         and can store an item on the net of the copper it touches, so this \
         is one commit plus a read-back, not an atomic transaction: every created item is read \
         back by UUID after the commit and the response comes from that read-back, which must \
         find none of the removed items. If KiCad stored any item on another net, the whole \
         batch is removed again in a second commit, which puts the items it had removed back, \
         and the call fails with plan_blocked naming each item and the net KiCad chose; if \
         KiCad created only some items, the commit is dropped and the call fails. KiCad's \
         message of an item does not carry every setting (before 10.0.7: a track's or arc's \
         solder mask, a via's free flag and teardrops), so an item put back must also read in \
         KiCad's board text as before. A removal or an item put back that cannot be confirmed, \
         or an unconfirmed commit that was to remove items, returns \
         mutation_outcome_uncertain with the UUIDs to inspect. \
         An item equal to copper already on the board is not matched or skipped.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path of the .kicad_pcb KiCad holds open" },
                "tracks": {
                    "type": "array",
                    "description": "Straight track segments to create; points {x, y} in mm",
                    "items": {
                        "type": "object",
                        "properties": track,
                        "required": ["start", "end", "width", "layer", "net"]
                    }
                },
                "arcs": {
                    "type": "array",
                    "description": "Arc tracks to create, each from start through mid to end; points {x, y} in mm",
                    "items": {
                        "type": "object",
                        "properties": arc,
                        "required": ["start", "mid", "end", "width", "layer", "net"]
                    }
                },
                "vias": {
                    "type": "array",
                    "description": "Vias to create; position {x, y} in mm",
                    "items": {
                        "type": "object",
                        "properties": via,
                        "required": ["position", "drill", "size", "net"]
                    }
                },
                "remove": {
                    "type": "array",
                    "description": "Unlocked tracks, arcs or vias to take off the board in the same commit, so new copper may lie where they lay: each by its UUID, or by its place, {net, layer, start, end} for a track or arc (either end first) and {net, position} for a via. A place must fit exactly one item of the board, each point within 0.001 mm",
                    "items": {
                        "type": ["string", "object"],
                        "minLength": 1,
                        "properties": {
                            "net": { "type": "string", "description": "Name of its net; empty for copper on no net" },
                            "layer": { "type": "string", "description": "Copper layer of a track or arc" },
                            "start": point_schema(),
                            "end": point_schema(),
                            "position": point_schema()
                        },
                        "required": ["net"]
                    }
                },
                "file": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Path of a JSON file to take the plan from, absolute or relative to the board's directory: one object with tracks, arcs, vias and remove, each as in this call, and no other key. Not together with any of those. Once links are resolved the file must lie in the board's directory or below; at most 8 MiB"
                },
                "limit": {
                    "type": "integer",
                    "minimum": 0,
                    "default": 50,
                    "description": "Most items listed in each of tracks, arcs, vias and removed; the counts, the plan, its revision and the commit take every item"
                },
                "dry_run": {
                    "type": "boolean",
                    "default": true,
                    "description": "Check the plan and return it with its plan_revision without writing"
                },
                "expected_plan_revision": {
                    "type": "string",
                    "description": "Required when dry_run is false: the plan_revision of a current dry run, or of plan_routed_board_import. With tracks, arcs, vias, remove and file omitted, as they must be for an import, the apply takes that plan from this server process"
                },
                "allow_copper_conflicts": {
                    "type": "boolean",
                    "default": false,
                    "description": "Apply even when an item would touch a pad, via, track or arc of another net, for a caller that removes that copper next (copper named in remove is no conflict). The conflicts are still reported, and an item KiCad stores on another net still removes the whole batch. This cannot override a check that cannot complete (plan_blocked)"
                },
                "drc": {
                    "type": "boolean",
                    "default": false,
                    "description": "Dry run only: also check the plan with kicad-cli's DRC on a copy of the board KiCad holds, as run_drc checks a saved board, and list each finding that names a planned item and each net of the plan, those of the items it removes included, that would still be missing connections. Findings are reported, not refused"
                },
                "skip_creepage": {
                    "type": "boolean",
                    "default": false,
                    "description": "With drc: check without the project's creepage constraints (KiCad checks creepage single-threaded over every net pair: minutes to hours on a large board). Every other rule still applies; drc.creepage_skipped says whether constraints were left out"
                }
            },
            "required": ["board"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_apply_copper(args, ctx).await }
    )
    .with_board_access(BoardAccess::LiveOnly)
}

// ─── The request ──────────────────────────────────────────────────────────────

/// A point in KiCad's board unit, the nanometre.
type Point = (i64, i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Track,
    Arc,
    Via,
}

impl Kind {
    fn of(item: &Item) -> Self {
        match item {
            Item::Track(_) => Self::Track,
            Item::Arc(_) => Self::Arc,
            Item::Via(_) => Self::Via,
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Track => "track",
            Self::Arc => "arc",
            Self::Via => "via",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct TrackRequest {
    start: Point,
    end: Point,
    width: i64,
    layer: BoardLayer,
    net: String,
}

/// An arc track to create: `track` bent through `mid`, a point of the arc
/// between its ends.
#[derive(Debug, Clone, PartialEq)]
struct ArcRequest {
    track: TrackRequest,
    mid: Point,
}

/// Whether one arc runs through the three points: they are not all on one line
/// and no two are the same.
pub(super) fn is_arc(start: Point, mid: Point, end: Point) -> bool {
    // Relative to the start; as i128 the products cannot overflow.
    let from_start = |(x, y): Point| {
        (
            i128::from(x) - i128::from(start.0),
            i128::from(y) - i128::from(start.1),
        )
    };
    let ((mx, my), (ex, ey)) = (from_start(mid), from_start(end));
    mx * ey != my * ex
}

#[derive(Debug, Clone, PartialEq)]
struct ViaRequest {
    position: Point,
    drill: i64,
    size: i64,
    net: String,
    via_type: ViaType,
    /// The drill's ends as the request gives them; F.Cu and B.Cu for a
    /// through via that gives none.
    start_layer: BoardLayer,
    end_layer: BoardLayer,
}

impl ViaRequest {
    /// The drill's ends, the one nearer F.Cu first, as KiCad orders them:
    /// `BL_F_Cu`, `BL_In1_Cu` … `BL_In30_Cu`, `BL_B_Cu` ascend.
    fn span(&self) -> (BoardLayer, BoardLayer) {
        let (start, end) = (self.start_layer, self.end_layer);
        if (start as i32) <= (end as i32) {
            (start, end)
        } else {
            (end, start)
        }
    }
}

/// A track, arc or via to take off the board, as the request names it.
#[derive(Debug, Clone, PartialEq)]
enum Removal {
    /// Its KIID, in lower case.
    Uuid(String),
    /// Where it lies. It must be the one item there.
    At(Place),
}

/// Where a track, arc or via lies: a via has no layer, and its position for both
/// ends.
#[derive(Debug, Clone, PartialEq)]
struct Place {
    net: String,
    layer: Option<i32>,
    ends: [Point; 2],
}

impl Place {
    /// The place of an item KiCad holds; `None` when KiCad left a point out.
    fn of(item: &Item) -> Option<Self> {
        let (layer, start, end) = match item {
            Item::Track(track) => (Some(track.layer), track.start, track.end),
            Item::Arc(arc) => (Some(arc.layer), arc.start, arc.end),
            Item::Via(via) => (None, via.position, via.position),
        };
        let point = |vector: Vector2| (vector.x_nm, vector.y_nm);
        Some(Self {
            net: item.net().to_string(),
            layer,
            ends: [point(start?), point(end?)],
        })
    }

    /// Whether an item at `self` is the one `asked` for: on its net and layer,
    /// with its ends, in either order, within [`PLACE_TOLERANCE_NM`].
    fn fits(&self, asked: &Self) -> bool {
        let near = |a: Point, b: Point| {
            let (dx, dy) = (i128::from(a.0 - b.0), i128::from(a.1 - b.1));
            dx * dx + dy * dy <= i128::from(PLACE_TOLERANCE_NM).pow(2)
        };
        let ([a, b], [start, end]) = (self.ends, asked.ends);
        // The ends first: they tell nearly all items apart, at the least cost.
        ((near(a, start) && near(b, end)) || (near(a, end) && near(b, start)))
            && self.layer == asked.layer
            && self.net == asked.net
    }

    /// The KIIDs of the `pieces` it fits.
    fn among(&self, pieces: &[(String, Self)]) -> Vec<String> {
        pieces
            .iter()
            .filter(|(_, piece)| piece.fits(self))
            .map(|(kiid, _)| kiid.clone())
            .collect()
    }

    /// Why the `found` items, none or several, do not settle which one it is.
    fn not_one(&self, found: &[String]) -> String {
        let [start, end] = self.ends.map(point_text);
        let (kind, place) = match self.layer {
            Some(layer) => (
                "tracks or arcs",
                format!(
                    "from {start} to {end} on {}",
                    BoardLayer::try_from(layer).map_or("an unnamed layer", layer_text)
                ),
            ),
            None => ("vias", format!("at {start}")),
        };
        format!(
            "fits {} {kind} of the board{}{}, not exactly one: {place}, {}, each point within {} mm",
            found.len(),
            if found.is_empty() { "" } else { ": " },
            found.join(", "),
            net_text(&self.net),
            mm_text(PLACE_TOLERANCE_NM)
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Request {
    tracks: Vec<TrackRequest>,
    arcs: Vec<ArcRequest>,
    vias: Vec<ViaRequest>,
    /// The tracks, arcs and vias to take off the board; no UUID is given twice,
    /// and `read_removed` refuses a place that names an item already named.
    remove: Vec<Removal>,
    /// The file the plan was read from, if it was not in the call.
    file: Option<PlanFile>,
}

/// Why the plan cannot be applied, under the argument path that names it, as
/// `tracks[3].width`.
#[derive(Debug, Clone, PartialEq)]
struct Fault {
    field: String,
    reason: String,
    /// The KIIDs to choose from, for a place that fits several items.
    candidates: Vec<String>,
}

impl Fault {
    fn new(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            reason: reason.into(),
            candidates: Vec::new(),
        }
    }
}

/// Every fault at once, so a large plan is corrected in one pass. The first
/// one is the structured error; the message lists them all and names the
/// `file` they are in.
fn refusal(faults: &[Fault], file: Option<&PlanFile>) -> CallToolResult {
    let first = &faults[0];
    let listed: Vec<String> = faults
        .iter()
        .take(LISTED_FAULTS)
        .map(|fault| format!("{}: {}", fault.field, fault.reason))
        .collect();
    let more = faults.len().saturating_sub(LISTED_FAULTS);
    let kind = if first.candidates.is_empty() {
        ToolErrorKind::InvalidArgument {
            field: first.field.clone(),
            reason: first.reason.clone(),
        }
    } else {
        ToolErrorKind::AmbiguousTarget {
            target: first.field.clone(),
            candidates: first.candidates.clone(),
        }
    };
    CallToolResult::error_kind(
        kind,
        format!(
            "apply_copper refused the plan{} before writing anything ({} fault{}): {}{}. Nothing \
             was written.",
            file.map_or_else(String::new, |file| format!(" in {}", file.shown())),
            faults.len(),
            if faults.len() == 1 { "" } else { "s" },
            listed.join("; "),
            if more > 0 {
                format!("; and {more} more")
            } else {
                String::new()
            }
        ),
    )
}

/// The faults `apply_copper` finds in `args` before it asks KiCad anything,
/// as `field: reason`, for tests of tools whose output feeds it.
#[cfg(test)]
pub(super) fn request_faults(args: &Value) -> Vec<String> {
    parse_request(args).err().map_or_else(Vec::new, |faults| {
        faults
            .iter()
            .map(|fault| format!("{}: {}", fault.field, fault.reason))
            .collect()
    })
}

/// The request as given, checked for everything that does not need the board.
fn parse_request(args: &Value) -> Result<Request, Vec<Fault>> {
    let mut faults = Vec::new();
    let mut request = Request::default();
    for key in PLAN_FIELDS {
        let items = match &args[key] {
            Value::Null => continue,
            Value::Array(items) => items,
            _ => {
                faults.push(Fault::new(key, "must be an array"));
                continue;
            }
        };
        for (index, item) in items.iter().enumerate() {
            let field = format!("{key}[{index}]");
            if key == "remove" {
                if let Some(place) = item.as_object() {
                    let place = parse_place(place, &field, &mut faults);
                    request.remove.extend(place.map(Removal::At));
                    continue;
                }
                match removed_uuid(item, &request.remove) {
                    Ok(uuid) => request.remove.push(uuid),
                    Err(reason) => faults.push(Fault::new(field, reason)),
                }
                continue;
            }
            if !item.is_object() {
                faults.push(Fault::new(field, "must be an object"));
                continue;
            }
            match key {
                "tracks" => request
                    .tracks
                    .extend(parse_track(item, &field, &mut faults)),
                "arcs" => request.arcs.extend(parse_arc(item, &field, &mut faults)),
                _ => request.vias.extend(parse_via(item, &field, &mut faults)),
            }
        }
    }
    if faults.is_empty() && request == Request::default() {
        faults.push(Fault::new(
            "tracks",
            "tracks, arcs, vias and remove are all empty, so there is nothing to do",
        ));
    }
    if faults.is_empty() {
        Ok(request)
    } else {
        Err(faults)
    }
}

/// A UUID to remove, in lower case: KiCad writes KIIDs so and reads them in
/// either case.
fn removed_uuid(value: &Value, before: &[Removal]) -> Result<Removal, String> {
    let uuid = value.as_str().unwrap_or_default().to_ascii_lowercase();
    if uuid.is_empty() {
        return Err("must be the UUID of a track, arc or via, or its place".to_string());
    }
    let repeats = format!("repeats {uuid}");
    let removal = Removal::Uuid(uuid);
    if before.contains(&removal) {
        Err(repeats)
    } else {
        Ok(removal)
    }
}

/// The place of an item to remove: a via's when it gives a `position`, else a
/// track's or an arc's.
fn parse_place(place: &Map<String, Value>, field: &str, faults: &mut Vec<Fault>) -> Option<Place> {
    let before = faults.len();
    let via = place.contains_key("position");
    let (kind, known): (_, &[&str]) = if via {
        ("a via", &["net", "position"])
    } else {
        ("a track or arc", &["net", "layer", "start", "end"])
    };
    for key in place.keys().filter(|key| !known.contains(&key.as_str())) {
        faults.push(Fault::new(
            format!("{field}.{key}"),
            format!(
                "is no field of the place of {kind}, which has {}",
                known.join(", ")
            ),
        ));
    }
    let given = |key: &str| place.get(key).unwrap_or(&Value::Null);
    let net = given("net").as_str();
    if net.is_none() {
        faults.push(Fault::new(format!("{field}.net"), "must be a net name"));
    }
    let mut end = |key: &str| point(given(key), &format!("{field}.{key}"), faults);
    let (layer, ends) = if via {
        let position = end("position");
        (None, [position, position])
    } else {
        let ends = [end("start"), end("end")];
        let layer = copper_layer(given("layer"), &format!("{field}.layer"), faults);
        (layer.map(|layer| layer as i32), ends)
    };
    if faults.len() != before {
        return None;
    }
    let [start, end] = ends;
    Some(Place {
        net: net?.to_string(),
        layer,
        ends: [start?, end?],
    })
}

fn parse_track(value: &Value, field: &str, faults: &mut Vec<Fault>) -> Option<TrackRequest> {
    parse_line(value, field, "a track of zero length", faults)
}

fn parse_arc(value: &Value, field: &str, faults: &mut Vec<Fault>) -> Option<ArcRequest> {
    let track = parse_line(value, field, "an arc that ends where it starts", faults);
    let mid = point(&value["mid"], &format!("{field}.mid"), faults);
    let (track, mid) = (track?, mid?);
    if !is_arc(track.start, mid, track.end) {
        faults.push(Fault::new(
            format!("{field}.mid"),
            format!(
                "{} is in line with the start {} and the end {} once rounded to the nanometre: \
                 no arc runs through them",
                point_text(mid),
                point_text(track.start),
                point_text(track.end)
            ),
        ));
        return None;
    }
    Some(ArcRequest { track, mid })
}

/// What a track and an arc have in common; `closed` names one whose end is its
/// start.
fn parse_line(
    value: &Value,
    field: &str,
    closed: &str,
    faults: &mut Vec<Fault>,
) -> Option<TrackRequest> {
    let before = faults.len();
    let start = point(&value["start"], &format!("{field}.start"), faults);
    let end = point(&value["end"], &format!("{field}.end"), faults);
    let width = length(&value["width"], &format!("{field}.width"), faults);
    let layer = copper_layer(&value["layer"], &format!("{field}.layer"), faults);
    let net = net_name(&value["net"], &format!("{field}.net"), faults);
    if let (Some(start), Some(end)) = (start, end)
        && start == end
    {
        faults.push(Fault::new(
            format!("{field}.end"),
            format!(
                "is the start point {} once rounded to the nanometre: {closed}",
                point_text(start)
            ),
        ));
    }
    if faults.len() != before {
        return None;
    }
    Some(TrackRequest {
        start: start?,
        end: end?,
        width: width?,
        layer: layer?,
        net: net?,
    })
}

fn parse_via(value: &Value, field: &str, faults: &mut Vec<Fault>) -> Option<ViaRequest> {
    let before = faults.len();
    let position = point(&value["position"], &format!("{field}.position"), faults);
    let drill = length(&value["drill"], &format!("{field}.drill"), faults);
    let size = length(&value["size"], &format!("{field}.size"), faults);
    let net = net_name(&value["net"], &format!("{field}.net"), faults);
    let span = via_span(value, field, faults);
    if let (Some(drill), Some(size)) = (drill, size)
        && drill >= size
    {
        faults.push(Fault::new(
            format!("{field}.drill"),
            format!(
                "is {} mm, not smaller than the via size {} mm",
                mm_text(drill),
                mm_text(size)
            ),
        ));
    }
    if faults.len() != before {
        return None;
    }
    let (via_type, start_layer, end_layer) = span?;
    Some(ViaRequest {
        position: position?,
        drill: drill?,
        size: size?,
        net: net?,
        via_type,
        start_layer,
        end_layer,
    })
}

/// A via's type and the copper layers its drill spans, as given. A through
/// via spans F.Cu to B.Cu, so its layers may be left out; KiCad resets any
/// other span of one to that (`PCB_VIA::SanitizeLayers`). KiCad tells a blind
/// via from a buried one by its span alone (`PCB_VIA::IsBlindVia`,
/// `IsBuriedVia`): a blind via has exactly one end on F.Cu or B.Cu, a buried
/// via neither. A micro via may join any two layers.
fn via_span(
    value: &Value,
    field: &str,
    faults: &mut Vec<Fault>,
) -> Option<(ViaType, BoardLayer, BoardLayer)> {
    let before = faults.len();
    let type_field = format!("{field}.via_type");
    let via_type = match &value["via_type"] {
        Value::Null => Some(("through", ViaType::VtThrough)),
        given => {
            let known = VIA_TYPES
                .into_iter()
                .find(|(name, _)| given.as_str() == Some(*name));
            if known.is_none() {
                faults.push(Fault::new(
                    &type_field,
                    "must be through, blind, buried or micro",
                ));
            }
            known
        }
    };
    let mut ends = Vec::new();
    for key in ["start_layer", "end_layer"] {
        if !value[key].is_null() {
            ends.push(copper_layer(&value[key], &format!("{field}.{key}"), faults));
        }
    }
    if faults.len() != before {
        return None;
    }
    let (name, via_type) = via_type?;
    let (start, end) = match ends[..] {
        [] if via_type == ViaType::VtThrough => (BoardLayer::BlFCu, BoardLayer::BlBCu),
        [Some(a), Some(b)] if a == b => {
            faults.push(Fault::new(
                format!("{field}.end_layer"),
                format!(
                    "is {}, as start_layer is: a via joins two layers",
                    layer_text(a)
                ),
            ));
            return None;
        }
        [Some(a), Some(b)] => (a, b),
        _ => {
            let missing = if value["start_layer"].is_null() {
                "start_layer"
            } else {
                "end_layer"
            };
            let reason = if via_type == ViaType::VtThrough {
                "a through via takes both start_layer and end_layer or neither".to_string()
            } else {
                format!("a {name} via needs both start_layer and end_layer")
            };
            faults.push(Fault::new(format!("{field}.{missing}"), reason));
            return None;
        }
    };
    let outer = |layer: BoardLayer| matches!(layer, BoardLayer::BlFCu | BoardLayer::BlBCu);
    let rule = match via_type {
        ViaType::VtThrough if !(outer(start) && outer(end)) => "a through via spans F.Cu to B.Cu",
        ViaType::VtBlind if outer(start) == outer(end) => {
            "a blind via has exactly one end on F.Cu or B.Cu"
        }
        ViaType::VtBuried if outer(start) || outer(end) => {
            "a buried via has neither end on F.Cu or B.Cu"
        }
        _ => return Some((via_type, start, end)),
    };
    faults.push(Fault::new(
        type_field,
        format!(
            "is {name}, but {} to {} is not its span: {rule}",
            layer_text(start),
            layer_text(end)
        ),
    ));
    None
}

/// The via types, named as `query_vias` names them.
const VIA_TYPES: [(&str, ViaType); 4] = [
    ("through", ViaType::VtThrough),
    ("blind", ViaType::VtBlind),
    ("buried", ViaType::VtBuried),
    ("micro", ViaType::VtMicro),
];

/// A via type as [`VIA_TYPES`] names it; `None` for any other.
fn via_type_name(via_type: ViaType) -> Option<&'static str> {
    VIA_TYPES
        .iter()
        .find(|(_, known)| *known == via_type)
        .map(|(name, _)| *name)
}

fn point(value: &Value, field: &str, faults: &mut Vec<Fault>) -> Option<Point> {
    if !value.is_object() {
        faults.push(Fault::new(field, "must be a point {x, y} in mm"));
        return None;
    }
    let x = coordinate(&value["x"], &format!("{field}.x"), faults);
    let y = coordinate(&value["y"], &format!("{field}.y"), faults);
    Some((x?, y?))
}

fn coordinate(value: &Value, field: &str, faults: &mut Vec<Fault>) -> Option<i64> {
    let Some(mm) = value.as_f64() else {
        faults.push(Fault::new(field, "must be a number of millimetres"));
        return None;
    };
    let nm = board_coordinate_nm(mm);
    if nm.is_none() {
        faults.push(Fault::new(field, beyond_board_limit(mm)));
    }
    nm
}

/// A width, drill or size: at least one nanometre once rounded.
fn length(value: &Value, field: &str, faults: &mut Vec<Fault>) -> Option<i64> {
    let nm = coordinate(value, field, faults)?;
    if nm <= 0 {
        faults.push(Fault::new(
            field,
            format!(
                "must be greater than 0 mm once rounded to the nanometre; got {} mm",
                value.as_f64().unwrap_or_default()
            ),
        ));
        return None;
    }
    Some(nm)
}

/// A copper layer this build can name to KiCad. Whether the board has it is
/// checked against the board in [`resolve`].
fn copper_layer(value: &Value, field: &str, faults: &mut Vec<Fault>) -> Option<BoardLayer> {
    let Some(name) = value.as_str() else {
        faults.push(Fault::new(field, "must be a layer name such as 'F.Cu'"));
        return None;
    };
    match builders::try_layer_from_name(name) {
        Err(error) => {
            faults.push(Fault::new(field, format!("{error:#}")));
            None
        }
        Ok(layer) if !builders::is_copper_layer(layer) => {
            faults.push(Fault::new(
                field,
                format!("'{name}' is not a copper layer: F.Cu, In1.Cu … In30.Cu or B.Cu"),
            ));
            None
        }
        Ok(layer) => Some(layer),
    }
}

fn net_name(value: &Value, field: &str, faults: &mut Vec<Fault>) -> Option<String> {
    match value.as_str() {
        None => {
            faults.push(Fault::new(field, "must be a net name"));
            None
        }
        Some("") => {
            faults.push(Fault::new(
                field,
                "names no net: apply_copper never creates copper without a net (net 0)",
            ));
            None
        }
        Some(net) => Some(net.to_string()),
    }
}

fn point_text((x, y): Point) -> String {
    format!("({}, {})", mm_text(x), mm_text(y))
}

fn point_json((x, y): Point) -> Value {
    json!({ "x": nm_to_mm(x), "y": nm_to_mm(y) })
}

fn layer_text(layer: BoardLayer) -> &'static str {
    builders::layer_name(layer).unwrap_or("an unnamed layer")
}

// ─── The plan from a file ─────────────────────────────────────────────────────

/// The file a plan was read from: its path with links resolved, and the SHA-256
/// of the bytes that were parsed.
#[derive(Debug, Clone, PartialEq)]
struct PlanFile {
    path: PathBuf,
    digest: [u8; 32],
}

impl PlanFile {
    /// Reads the file `given`, absolute or relative to the board file's
    /// directory, once. With the links in both paths resolved it must be a
    /// regular file in that directory or below. `board_path` must lead to a
    /// board file: any other path would open its own directory.
    fn read(given: &Path, board_path: &Path) -> Refusal<(Self, Vec<u8>)> {
        let refused = |reason: String| invalid_arg("file", reason);
        let board = (board_path.canonicalize().ok())
            .filter(|board| board.is_file() && extension_is(board, "kicad_pcb"))
            .ok_or_else(|| {
                invalid_arg(
                    "board",
                    format!(
                        "{} is no board file (.kicad_pcb), and a plan file is read only from the \
                         directory of one",
                        display_path(board_path)
                    ),
                )
            })?;
        let directory = board.parent().unwrap_or(&board);
        let asked = directory.join(given);
        // Missing or unreadable, as DEV.md defines the kind.
        let not_found = |message: String| {
            CallToolResult::error_kind(
                ToolErrorKind::file_not_found_with_checked(given, &asked),
                format!("{message}. Nothing was written."),
            )
        };
        let path = asked.canonicalize().map_err(|error| {
            let shown = display_path(&asked);
            match error.kind() {
                ErrorKind::NotFound => not_found(format!("The plan file does not exist: {shown}")),
                ErrorKind::PermissionDenied => {
                    not_found(format!("{shown} cannot be read: {error}"))
                }
                _ => refused(format!("{shown} cannot be resolved: {error}")),
            }
        })?;
        if !path.starts_with(directory) {
            return Err(refused(format!(
                "{} lies outside the board's directory {} once links are resolved",
                display_path(&asked),
                display_path(directory)
            )));
        }
        let shown = display_path(&path);
        // Asked before the file is opened: opening a pipe waits for a writer.
        if !path.metadata().is_ok_and(|found| found.is_file()) {
            return Err(refused(format!("{shown} is not a regular file")));
        }
        let limit = PLAN_FILE_MIB * 1024 * 1024;
        let mut bytes = Vec::new();
        std::fs::File::open(&path)
            .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
            .map_err(|error| {
                let reason = format!("{shown} cannot be read: {error}");
                match error.kind() {
                    ErrorKind::PermissionDenied => not_found(reason),
                    _ => refused(reason),
                }
            })?;
        if bytes.len() as u64 > limit {
            return Err(refused(format!(
                "{shown} is larger than {PLAN_FILE_MIB} MiB, the most a plan file may be"
            )));
        }
        let digest = Sha256::digest(&bytes).into();
        Ok((Self { path, digest }, bytes))
    }

    /// Whether the file still holds what the plan was read from.
    fn is_unchanged(&self, board_path: &Path) -> bool {
        Self::read(&self.path, board_path).is_ok_and(|(now, _)| now == *self)
    }

    fn shown(&self) -> String {
        display_path(&self.path)
    }
}

/// The request in the file `given`. Its object is refused for what the call's
/// arguments are refused for, by the tool's input schema and then by
/// [`parse_request`]: the schema names a key it does not know, which the parser
/// would pass over.
fn request_from_file(given: &Path, board_path: &Path) -> Refusal<Request> {
    let (file, bytes) = PlanFile::read(given, board_path)?;
    let malformed = |reason: String| {
        crate::tools::malformed_file_refusal(&file.path, "Cannot read the plan file", reason)
    };
    let text = std::str::from_utf8(&bytes)
        .map_err(|error| malformed(format!("it is not UTF-8: {error}")))?;
    let mut plan: Value = serde_json::from_str(text)
        .map_err(|error| malformed(format!("it is not JSON: {error}")))?;
    let Some(fields) = plan.as_object_mut() else {
        return Err(malformed(
            "it does not hold one JSON object with tracks, arcs, vias and remove".to_string(),
        ));
    };
    let mut faults: Vec<Fault> = fields
        .keys()
        .filter(|key| !PLAN_FIELDS.contains(&key.as_str()))
        .map(|key| {
            Fault::new(
                key,
                "is no field of a plan file, which holds tracks, arcs, vias and remove",
            )
        })
        .collect();
    if faults.is_empty() {
        fields.insert("board".to_string(), json!(display_path(board_path)));
        let call = tool();
        faults = call
            .input_validator
            .iter_errors(&plan)
            .map(|error| {
                let (field, mut reason) = schema_validation_error(&call.input_schema, &error);
                if let Some((end, _)) = reason.char_indices().nth(FAULT_REASON_CHARS) {
                    reason.truncate(end);
                    reason.push('…');
                }
                Fault::new(field, reason)
            })
            .collect();
    }
    let request = if faults.is_empty() {
        parse_request(&plan)
    } else {
        Err(faults)
    };
    match request {
        Ok(request) => Ok(Request {
            file: Some(file),
            ..request
        }),
        Err(faults) => Err(refusal(&faults, Some(&file))),
    }
}

// ─── The plan against the board ───────────────────────────────────────────────

/// The request resolved against the board KiCad holds: each net's code read
/// from KiCad's net table, and each item to remove as KiCad holds it.
#[derive(Debug, Clone, PartialEq)]
struct Plan {
    tracks: Vec<(TrackRequest, i32)>,
    arcs: Vec<(ArcRequest, i32)>,
    vias: Vec<(ViaRequest, i32)>,
    removed: Vec<Removed>,
    file: Option<PlanFile>,
}

/// An item to remove as KiCad held it when the plan was resolved.
#[derive(Debug, Clone, PartialEq)]
struct Removed {
    held: Stored,
    /// KiCad's own message of it, with what a newer KiCad sent that Copperpour
    /// cannot read, which creates it again as it was.
    message: prost_types::Any,
}

/// The board's items of the kinds `places` ask for: each one's KIID and place.
fn read_places(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    places: &[&Place],
) -> anyhow::Result<Vec<(String, Place)>> {
    let mut kinds = Vec::new();
    if places.iter().any(|place| place.layer.is_some()) {
        kinds.extend([Kot::KotPcbTrace, Kot::KotPcbArc]);
    }
    if places.iter().any(|place| place.layer.is_none()) {
        kinds.push(Kot::KotPcbVia);
    }
    let mut pieces = Vec::new();
    for kind in kinds {
        for message in client.get_items_of_types_verified_in(document.clone(), &[kind])? {
            let piece = Item::decode(&message)?
                .and_then(|item| Some((item.id()?.to_string(), Place::of(&item)?)))
                .context("KiCad sent a track, arc or via without its UUID or its place")?;
            pieces.push(piece);
        }
    }
    Ok(pieces)
}

/// The items `remove` names, or why one of them cannot be removed. A place is
/// looked up here, at the dry run and again at the apply; what is found counts
/// from then on as if its UUID had been given.
fn read_removed(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    nets: &[IpcNet],
    remove: &[Removal],
) -> anyhow::Result<Result<Vec<Removed>, Vec<Fault>>> {
    let places: Vec<&Place> = remove
        .iter()
        .filter_map(|removal| match removal {
            Removal::At(place) => Some(place),
            Removal::Uuid(_) => None,
        })
        .collect();
    let pieces = read_places(client, &document, &places)?;
    let mut seen = HashSet::new();
    let named: Vec<Result<String, Fault>> = remove
        .iter()
        .enumerate()
        .map(|(index, removal)| {
            let field = format!("remove[{index}]");
            let uuid = match removal {
                Removal::Uuid(uuid) => uuid.clone(),
                Removal::At(place) => {
                    let mut found = place.among(&pieces);
                    match found.len() {
                        1 => found.remove(0),
                        0 if nets.iter().all(|net| net.name != place.net) => {
                            return Err(Fault::new(format!("{field}.net"), no_net(&place.net)));
                        }
                        _ => {
                            return Err(Fault {
                                reason: place.not_one(&found),
                                field,
                                candidates: found,
                            });
                        }
                    }
                }
            };
            if seen.insert(uuid.clone()) {
                Ok(uuid)
            } else {
                Err(Fault::new(field, format!("repeats {uuid}")))
            }
        })
        .collect();
    let uuids: Vec<String> = named.iter().flatten().cloned().collect();
    let mut found = HashMap::new();
    for mut message in client.get_items_by_id_in(document, &uuids)? {
        if let Some(item) = Item::decode(&message)?
            && let Some(held) = stored(&item)
        {
            client.keep_unread_fields_of(&held.kiid, &mut message)?;
            let removed = Removed { held, message };
            found.insert(removed.held.kiid.clone(), (item.is_unlocked(), removed));
        }
    }
    let mut removed = Vec::with_capacity(remove.len());
    let mut faults = Vec::new();
    for (index, named) in named.into_iter().enumerate() {
        let uuid = match named {
            Ok(uuid) => uuid,
            Err(fault) => {
                faults.push(fault);
                continue;
            }
        };
        let reason = match found.remove(&uuid) {
            Some((true, item)) => {
                removed.push(item);
                continue;
            }
            Some((false, item)) => format!(
                "the {} {uuid} is locked or of unknown lock state: unlock it first \
                 (set_routing_lock)",
                item.held.kind.noun()
            ),
            None => format!("the board has no track, arc or via with the UUID {uuid}"),
        };
        faults.push(Fault::new(format!("remove[{index}]"), reason));
    }
    Ok(if faults.is_empty() {
        Ok(removed)
    } else {
        Err(faults)
    })
}

/// Resolve every net and check every layer, collecting all faults. The items
/// to remove are read apart, by [`read_removed`].
fn resolve(
    request: &Request,
    nets: &[IpcNet],
    enabled: &IpcEnabledLayers,
) -> Result<Plan, Vec<Fault>> {
    // Net 0 is KiCad's "no net"; it is never a target, whatever its name.
    let codes: HashMap<&str, i32> = nets
        .iter()
        .filter(|net| net.netcode != 0 && !net.name.is_empty())
        .map(|net| (net.name.as_str(), net.netcode))
        .collect();
    let layers: BTreeSet<i32> = enabled.layers.iter().map(|layer| layer.id).collect();
    let mut faults = Vec::new();
    let lookup = |net: &str, field: String, faults: &mut Vec<Fault>| match codes.get(net) {
        Some(code) => Some(*code),
        None => {
            faults.push(Fault::new(field, no_net(net)));
            None
        }
    };
    let check_layer = |layer: BoardLayer, field: String, faults: &mut Vec<Fault>| {
        if !layers.contains(&(layer as i32)) {
            faults.push(Fault::new(
                field,
                format!(
                    "the board has no layer {}: its copper layers are {}",
                    layer_text(layer),
                    copper_layers_text(&layers)
                ),
            ));
        }
    };
    // A track's or arc's layer and net.
    let line = |track: &TrackRequest, field: String, faults: &mut Vec<Fault>| {
        check_layer(track.layer, format!("{field}.layer"), faults);
        lookup(&track.net, format!("{field}.net"), faults)
    };
    let mut plan = Plan {
        tracks: Vec::with_capacity(request.tracks.len()),
        arcs: Vec::with_capacity(request.arcs.len()),
        vias: Vec::with_capacity(request.vias.len()),
        removed: Vec::new(),
        file: request.file.clone(),
    };
    for (index, track) in request.tracks.iter().enumerate() {
        if let Some(code) = line(track, format!("tracks[{index}]"), &mut faults) {
            plan.tracks.push((track.clone(), code));
        }
    }
    for (index, arc) in request.arcs.iter().enumerate() {
        if let Some(code) = line(&arc.track, format!("arcs[{index}]"), &mut faults) {
            plan.arcs.push((arc.clone(), code));
        }
    }
    for (index, via) in request.vias.iter().enumerate() {
        for (key, layer) in [
            ("start_layer", via.start_layer),
            ("end_layer", via.end_layer),
        ] {
            check_layer(layer, format!("vias[{index}].{key}"), &mut faults);
        }
        if let Some(code) = lookup(&via.net, format!("vias[{index}].net"), &mut faults) {
            plan.vias.push((via.clone(), code));
        }
    }
    if faults.is_empty() {
        Ok(plan)
    } else {
        Err(faults)
    }
}

fn copper_layers_text(layers: &BTreeSet<i32>) -> String {
    layers
        .iter()
        .filter_map(|id| BoardLayer::try_from(*id).ok())
        .filter(|layer| builders::is_copper_layer(*layer))
        .map(layer_text)
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a dry run promises an apply: this plan, on the document KiCad named
/// for the board, with this net table and these enabled layers. A renamed,
/// added or removed net, a changed layer set, an item to remove that KiCad no
/// longer holds as it was, or a changed plan file makes it stale.
fn plan_revision(
    document: &DocumentSpecifier,
    nets: &[IpcNet],
    enabled: &IpcEnabledLayers,
    plan: &Plan,
) -> String {
    fn field(digest: &mut Sha256, bytes: &[u8]) {
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    }
    fn line(digest: &mut Sha256, track: &TrackRequest, code: i32) {
        for value in [
            track.start.0,
            track.start.1,
            track.end.0,
            track.end.1,
            track.width,
        ] {
            digest.update(value.to_le_bytes());
        }
        digest.update((track.layer as i32).to_le_bytes());
        field(digest, track.net.as_bytes());
        digest.update(code.to_le_bytes());
    }
    let mut digest = Sha256::new();
    field(&mut digest, b"apply_copper/1");
    field(&mut digest, &document.encode_to_vec());
    let mut table: Vec<(&str, i32)> = nets
        .iter()
        .map(|net| (net.name.as_str(), net.netcode))
        .collect();
    table.sort_unstable();
    digest.update((table.len() as u64).to_le_bytes());
    for (name, code) in table {
        field(&mut digest, name.as_bytes());
        digest.update(code.to_le_bytes());
    }
    let layers: BTreeSet<i32> = enabled.layers.iter().map(|layer| layer.id).collect();
    digest.update((layers.len() as u64).to_le_bytes());
    for id in layers {
        digest.update(id.to_le_bytes());
    }
    digest.update(enabled.copper_layer_count.to_le_bytes());
    digest.update((plan.tracks.len() as u64).to_le_bytes());
    for (track, code) in &plan.tracks {
        line(&mut digest, track, *code);
    }
    digest.update((plan.arcs.len() as u64).to_le_bytes());
    for (arc, code) in &plan.arcs {
        line(&mut digest, &arc.track, *code);
        digest.update(arc.mid.0.to_le_bytes());
        digest.update(arc.mid.1.to_le_bytes());
    }
    digest.update((plan.vias.len() as u64).to_le_bytes());
    for (via, code) in &plan.vias {
        for value in [via.position.0, via.position.1, via.drill, via.size] {
            digest.update(value.to_le_bytes());
        }
        let (start, end) = via.span();
        for value in [via.via_type as i32, start as i32, end as i32] {
            digest.update(value.to_le_bytes());
        }
        field(&mut digest, via.net.as_bytes());
        digest.update(code.to_le_bytes());
    }
    digest.update((plan.removed.len() as u64).to_le_bytes());
    for removed in &plan.removed {
        field(&mut digest, removed.message.type_url.as_bytes());
        field(&mut digest, &removed.message.value);
    }
    // Two dry runs of one plan in two files are two plans to keep. A plan given
    // in the call adds nothing.
    if let Some(file) = &plan.file {
        field(&mut digest, file.path.as_os_str().as_encoded_bytes());
        field(&mut digest, &file.digest);
    }
    format!("sha256:{}", encode_hex(&digest.finalize()))
}

/// What a plan of `plan_routed_board_import` is graded against, all of which
/// must be the same when it is applied.
#[derive(PartialEq)]
struct GradedOn {
    /// KiCad's text of the board.
    board_text: String,
    /// The rules the project's saved files hold ([`saved_rules`]).
    rules: String,
    /// The effective net class of each net in KiCad. A class changed there is
    /// in neither of the others until the project is saved.
    classes: BTreeMap<String, NetClass>,
}

impl GradedOn {
    fn read(
        client: &KiCadIpcClient,
        document: DocumentSpecifier,
        project_board: &Path,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            rules: saved_rules(project_board),
            classes: client.get_effective_net_classes_in(document.clone())?,
            board_text: client.save_document_to_string_in(document)?,
        })
    }
}

/// The revision of a plan graded against the whole board: `revision` and what
/// it was graded on.
fn graded_revision(revision: &str, on: &GradedOn) -> String {
    let classes = format!("{:?}", on.classes);
    let mut digest = Sha256::new();
    for part in [
        "routed_board_import/1",
        revision,
        &on.board_text,
        &on.rules,
        &classes,
    ] {
        digest.update((part.len() as u64).to_le_bytes());
        digest.update(part.as_bytes());
    }
    format!("sha256:{}", encode_hex(&digest.finalize()))
}

/// What the project's saved files say of the rules a DRC of `board_path`
/// applies: the project's design settings, net and component classes and tuning
/// profiles, its custom rules, and the text variables KiCad expands in those. The
/// rest of a `.kicad_pro` is KiCad's own state, which it rewrites without a rule
/// having changed. A file that cannot be read says so here, so that it is a
/// change.
fn saved_rules(board_path: &Path) -> String {
    let read = |extension: &str| {
        std::fs::read_to_string(board_path.with_extension(extension))
            .map_err(|error| format!("unreadable: {:?}", error.kind()))
    };
    let project = read("kicad_pro").map_or_else(
        |error| error,
        |text| match serde_json::from_str::<Value>(&text) {
            Ok(project) => json!([
                project["board"]["design_settings"],
                project["net_settings"],
                project["component_class_settings"],
                project["tuning_profiles"],
                project["text_variables"],
            ])
            .to_string(),
            Err(_) => text,
        },
    );
    let custom = read("kicad_dru").unwrap_or_else(|error| error);
    json!([project, custom]).to_string()
}

/// The dry run's answer: the plan as it will be sent, each list cut at `limit`.
fn plan_json(plan: &Plan, revision: &str, limit: usize) -> Value {
    let line = |track: &TrackRequest, code: i32| {
        json!({
            "start": point_json(track.start),
            "end": point_json(track.end),
            "width": nm_to_mm(track.width),
            "layer": layer_text(track.layer),
            "net": track.net,
            "net_code": code,
        })
    };
    let arc = |(arc, code): &(ArcRequest, i32)| {
        let mut row = line(&arc.track, *code);
        row["mid"] = point_json(arc.mid);
        row
    };
    let tracks = plan.tracks.iter().map(|(track, code)| line(track, *code));
    let vias = plan.vias.iter().map(|(via, code)| {
        json!({
            "position": point_json(via.position),
            "drill": nm_to_mm(via.drill),
            "size": nm_to_mm(via.size),
            "net": via.net,
            "net_code": code,
            "via_type": via_type_name(via.via_type),
            "start_layer": layer_text(via.span().0),
            "end_layer": layer_text(via.span().1),
        })
    });
    let mut answer = json!({
        "dry_run": true,
        "plan_revision": revision,
        "source": "ipc",
    });
    list_items(
        &mut answer,
        plan,
        Some(limit),
        [
            tracks.collect(),
            plan.arcs.iter().map(arc).collect(),
            vias.collect(),
        ],
    );
    answer
}

/// Counts in `answer` the new tracks, arcs and vias, as `rows`, and the items
/// `plan` removes. Given a `limit`, lists the first that many of each, with how
/// many it shows and whether that cuts the list short. The plan's file is named
/// when it has one.
fn list_items(answer: &mut Value, plan: &Plan, limit: Option<usize>, rows: [Vec<Value>; 3]) {
    let [tracks, arcs, vias] = rows;
    for (key, noun, rows) in [
        ("tracks", "track", tracks),
        ("arcs", "arc", arcs),
        ("vias", "via", vias),
        ("removed", "removed", removed_json(&plan.removed)),
    ] {
        answer[format!("{noun}_count")] = json!(rows.len());
        let Some(limit) = limit else {
            continue;
        };
        let listed = BoundedList::new(&rows, limit);
        answer[format!("{noun}_shown")] = json!(listed.shown);
        answer[format!("{noun}_truncated")] = json!(listed.truncated);
        answer[key] = json!(listed.items);
    }
    if let Some(file) = &plan.file {
        answer["file"] = json!(file.shown());
    }
}

/// The removed items as the answers list them: as the read-back lists items,
/// with their `kind`.
fn removed_json(removed: &[Removed]) -> Vec<Value> {
    removed
        .iter()
        .map(|removed| {
            let mut report = removed.held.report.clone();
            report["kind"] = json!(removed.held.kind.noun());
            report
        })
        .collect()
}

/// How many dry-run plans this server process keeps.
const KEPT_PLANS: usize = 8;

/// The latest dry runs' requests by `plan_revision`, oldest first, so an apply
/// can name its plan by revision alone instead of sending it again. An apply
/// still resolves the request against the board and recomputes the revision.
#[derive(Default)]
struct KeptPlans(Mutex<VecDeque<(String, KeptPlan)>>);

#[derive(Clone)]
struct KeptPlan {
    board_path: PathBuf,
    request: Request,
    /// For a plan whose revision is a [`graded_revision`], the board's path as
    /// the caller gave it: the project is beside it, where a link's target can
    /// have another or none.
    graded: Option<PathBuf>,
}

impl KeptPlans {
    fn keep(&self, revision: String, board_path: &Path, request: &Request, graded: Option<&Path>) {
        let mut plans = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        plans.push_back((
            revision,
            KeptPlan {
                board_path: board_path.to_path_buf(),
                request: request.clone(),
                graded: graded.map(Path::to_path_buf),
            },
        ));
        if plans.len() > KEPT_PLANS {
            plans.pop_front();
        }
    }

    /// The latest of that revision: a dry run that names an item by its UUID and
    /// one that names it by its place have the same.
    fn get(&self, revision: &str) -> Option<KeptPlan> {
        let plans = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        plans
            .iter()
            .rev()
            .find(|(kept, _)| kept == revision)
            .map(|(_, plan)| plan.clone())
    }
}

/// One item of the batch as the responses name it.
struct Requested {
    label: String,
    kind: Kind,
    net: String,
    place: String,
}

impl Plan {
    /// Every net the plan puts copper on or takes it off.
    fn net_names(&self) -> BTreeSet<&str> {
        let tracks = self.tracks.iter().map(|(track, _)| track.net.as_str());
        let arcs = self.arcs.iter().map(|(arc, _)| arc.track.net.as_str());
        let vias = self.vias.iter().map(|(via, _)| via.net.as_str());
        let removed = self.removed.iter().map(|item| item.held.net.as_str());
        tracks.chain(arcs).chain(vias).chain(removed).collect()
    }

    /// The items in the order they are sent: tracks, arcs, then vias.
    fn requested(&self) -> Vec<Requested> {
        let tracks = self
            .tracks
            .iter()
            .enumerate()
            .map(|(index, (track, _))| Requested {
                label: format!("tracks[{index}]"),
                kind: Kind::Track,
                net: track.net.clone(),
                place: format!(
                    "{}-{} on {}",
                    point_text(track.start),
                    point_text(track.end),
                    layer_text(track.layer)
                ),
            });
        let arcs = self
            .arcs
            .iter()
            .enumerate()
            .map(|(index, (arc, _))| Requested {
                label: format!("arcs[{index}]"),
                kind: Kind::Arc,
                net: arc.track.net.clone(),
                place: format!(
                    "{}-{}-{} on {}",
                    point_text(arc.track.start),
                    point_text(arc.mid),
                    point_text(arc.track.end),
                    layer_text(arc.track.layer)
                ),
            });
        let vias = self
            .vias
            .iter()
            .enumerate()
            .map(|(index, (via, _))| Requested {
                label: format!("vias[{index}]"),
                kind: Kind::Via,
                net: via.net.clone(),
                place: format!("at {}", point_text(via.position)),
            });
        tracks.chain(arcs).chain(vias).collect()
    }

    /// The KIIDs of the items to remove.
    fn removed_kiids(&self) -> Vec<String> {
        kiids_of(&self.removed)
    }

    /// The items as the copper check tests them, in the order they are sent,
    /// each under the name `name` gives its label.
    fn planned_copper(&self, name: impl Fn(String) -> String) -> Vec<PlannedCopper> {
        let tracks = self.tracks.iter().enumerate().map(|(index, (track, _))| {
            PlannedCopper::track(
                name(format!("tracks[{index}]")),
                track.start,
                track.end,
                track.width,
                track.layer,
                &track.net,
            )
        });
        let arcs = self.arcs.iter().enumerate().map(|(index, (arc, _))| {
            PlannedCopper::arc(
                name(format!("arcs[{index}]")),
                [arc.track.start, arc.mid, arc.track.end],
                arc.track.width,
                arc.track.layer,
                &arc.track.net,
            )
        });
        let vias = self.vias.iter().enumerate().map(|(index, (via, _))| {
            PlannedCopper::via(
                name(format!("vias[{index}]")),
                via.position,
                via.size,
                via.span(),
                &via.net,
            )
        });
        tracks.chain(arcs).chain(vias).collect()
    }

    /// Each item's label and its text as KiCad 10 writes a track, arc or via
    /// (`PCB_IO_KICAD_SEXPR::format( const PCB_TRACK* )`), up to its UUID: a
    /// via with the normal padstack it is created with, whose type token
    /// KiCad leaves out for a through via.
    fn item_texts(&self) -> Vec<(String, String)> {
        let point = |(x, y): Point| format!("{} {}", mm_text(x), mm_text(y));
        // What a track and an arc end in alike.
        let rest = |track: &TrackRequest| {
            format!(
                "(end {}) (width {}) (layer {}) (net {})",
                point(track.end),
                mm_text(track.width),
                quote(layer_text(track.layer)),
                quote(&track.net)
            )
        };
        let tracks = self.tracks.iter().enumerate().map(|(index, (track, _))| {
            (
                format!("tracks[{index}]"),
                format!("(segment (start {}) {}", point(track.start), rest(track)),
            )
        });
        let arcs = self.arcs.iter().enumerate().map(|(index, (arc, _))| {
            (
                format!("arcs[{index}]"),
                format!(
                    "(arc (start {}) (mid {}) {}",
                    point(arc.track.start),
                    point(arc.mid),
                    rest(&arc.track)
                ),
            )
        });
        let vias = self.vias.iter().enumerate().map(|(index, (via, _))| {
            // `parse_via` takes only the four types of `VIA_TYPES`.
            let kind = match via.via_type {
                ViaType::VtBlind => " blind",
                ViaType::VtBuried => " buried",
                ViaType::VtMicro => " micro",
                ViaType::VtThrough | ViaType::VtUnknown | ViaType::VtBlindBuried => "",
            };
            let (start, end) = via.span();
            (
                format!("vias[{index}]"),
                format!(
                    "(via{kind} (at {}) (size {}) (drill {}) (layers {} {}) (net {})",
                    point(via.position),
                    mm_text(via.size),
                    mm_text(via.drill),
                    quote(layer_text(start)),
                    quote(layer_text(end)),
                    quote(&via.net)
                ),
            )
        });
        tracks.chain(arcs).chain(vias).collect()
    }

    /// The `CreateItems` payload, in exact nanometres: the builders take
    /// millimetres, so the plan's nanometre geometry is set after them rather
    /// than converted back and forth.
    fn items(&self) -> Vec<prost_types::Any> {
        let vector = |(x_nm, y_nm): Point| Some(Vector2 { x_nm, y_nm });
        let square = |nm: i64| Some(Vector2 { x_nm: nm, y_nm: nm });
        let width = |nm: i64| Some(Distance { value_nm: nm });
        let tracks = self.tracks.iter().map(|(track, code)| {
            let mut item =
                builders::build_track(&track.net, *code, "F.Cu", 0.0, 0.0, 0.0, 0.0, 0.0);
            item.start = vector(track.start);
            item.end = vector(track.end);
            item.width = width(track.width);
            item.layer = track.layer as i32;
            pack_any(&item, TRACK)
        });
        let arcs = self.arcs.iter().map(|(ArcRequest { track, mid }, code)| {
            let mut item = builders::build_track_arc(
                &track.net, *code, "F.Cu", 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
            );
            item.start = vector(track.start);
            item.mid = vector(*mid);
            item.end = vector(track.end);
            item.width = width(track.width);
            item.layer = track.layer as i32;
            pack_any(&item, ARC)
        });
        let vias = self.vias.iter().map(|(via, code)| {
            let mut item = builders::build_via(&via.net, *code, 0.0, 0.0, 0.0, 0.0);
            item.position = vector(via.position);
            item.r#type = via.via_type as i32;
            let (start, end) = via.span();
            if let Some(stack) = item.pad_stack.as_mut() {
                // KiCad takes a via's layers from its drill; the stack lists
                // the two ends, as KiCad's own blind vias do.
                stack.layers = vec![start as i32, end as i32];
                if let Some(drill) = stack.drill.as_mut() {
                    drill.diameter = square(via.drill);
                    drill.start_layer = start as i32;
                    drill.end_layer = end as i32;
                }
                for layer in &mut stack.copper_layers {
                    layer.size = square(via.size);
                }
            }
            pack_any(&item, VIA)
        });
        tracks.chain(arcs).chain(vias).collect()
    }
}

// ─── What KiCad made of it ────────────────────────────────────────────────────

/// The KIID of an item KiCad handed back, when it is the kind requested.
fn created_kiid(item: &prost_types::Any, kind: Kind) -> Option<String> {
    let item = Item::decode(item).ok()??;
    let kiid = item.id().filter(|id| !id.is_empty())?;
    (Kind::of(&item) == kind).then(|| kiid.to_string())
}

/// A `CreateItems` answer that did not create the batch as planned.
#[derive(Debug, Default)]
struct Unapplied {
    /// KIIDs of the items KiCad did create, staged in the commit.
    staged: Vec<String>,
    /// Items KiCad refused, with its status and reason.
    refused: Vec<String>,
    /// Answers that cannot be read: a created item without a usable KIID.
    unreadable: Vec<String>,
}

/// The KIIDs KiCad assigned, in request order, or what went wrong.
fn created_kiids(
    requested: &[Requested],
    results: &[IpcItemCreation],
) -> Result<Vec<String>, Unapplied> {
    let mut unapplied = Unapplied::default();
    let mut kiids = Vec::with_capacity(results.len());
    let mut seen = HashSet::new();
    for (request, result) in requested.iter().zip(results) {
        if !result.created {
            unapplied.refused.push(format!(
                "{} ({} {}): KiCad refused it with {}{}",
                request.label,
                request.kind.noun(),
                request.place,
                result.status,
                if result.error_message.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", result.error_message)
                }
            ));
            continue;
        }
        match result
            .item
            .as_ref()
            .and_then(|item| created_kiid(item, request.kind))
        {
            Some(kiid) if seen.insert(kiid.clone()) => {
                unapplied.staged.push(kiid.clone());
                kiids.push(kiid);
            }
            Some(kiid) => unapplied.unreadable.push(format!(
                "{}: KiCad gave it the KIID {kiid} it had already given another item",
                request.label
            )),
            None => unapplied.unreadable.push(format!(
                "{}: KiCad reported it created but sent back no {} with a KIID, so it could not \
                 be read back",
                request.label,
                request.kind.noun()
            )),
        }
    }
    if unapplied.refused.is_empty() && unapplied.unreadable.is_empty() {
        Ok(kiids)
    } else {
        Err(unapplied)
    }
}

/// A track, arc or via as KiCad holds it.
#[derive(Debug, Clone, PartialEq)]
struct Stored {
    kiid: String,
    kind: Kind,
    net: String,
    report: Value,
}

fn stored_item(item: &prost_types::Any) -> Option<Stored> {
    stored(&Item::decode(item).ok()??)
}

/// `None` for an item without a KIID.
fn stored(item: &Item) -> Option<Stored> {
    let kiid = item.id()?.to_string();
    let net = item.net().to_string();
    let layer = |id: i32| BoardLayer::try_from(id).ok().and_then(builders::layer_name);
    let point =
        |vector: Option<Vector2>| vector.map_or(Value::Null, |v| point_json((v.x_nm, v.y_nm)));
    let line = |start, end, width: Option<Distance>, layer_id| {
        json!({
            "uuid": kiid,
            "start": point(start),
            "end": point(end),
            "width": width.map(|width| nm_to_mm(width.value_nm)),
            "layer": layer(layer_id),
            "net": net,
        })
    };
    let report = match item {
        Item::Track(track) => line(track.start, track.end, track.width, track.layer),
        Item::Arc(arc) => {
            let mut report = line(arc.start, arc.end, arc.width, arc.layer);
            report["mid"] = point(arc.mid);
            report
        }
        Item::Via(via) => {
            let stack = via.pad_stack.as_ref();
            let drill = stack.and_then(|stack| stack.drill.as_ref());
            json!({
                "uuid": kiid,
                "position": point(via.position),
                "drill": drill
                    .and_then(|drill| drill.diameter)
                    .map(|diameter| nm_to_mm(diameter.x_nm)),
                "size": stack
                    .and_then(|stack| stack.copper_layers.first())
                    .and_then(|layer| layer.size)
                    .map(|size| nm_to_mm(size.x_nm)),
                "net": net,
                "via_type": ViaType::try_from(via.r#type).ok().and_then(via_type_name),
                "start_layer": drill.and_then(|drill| layer(drill.start_layer)),
                "end_layer": drill.and_then(|drill| layer(drill.end_layer)),
            })
        }
    };
    Some(Stored {
        kind: Kind::of(item),
        kiid,
        net,
        report,
    })
}

/// The read-back of every created item, in request order, or why it does
/// not account for the batch: `items` is what a lookup of the created
/// `kiids` and of the `removed` ones found.
fn read_back(
    requested: &[Requested],
    kiids: &[String],
    removed: &[String],
    items: &[prost_types::Any],
) -> Result<Vec<Stored>, String> {
    let created: HashSet<&str> = kiids.iter().map(String::as_str).collect();
    let mut by_kiid: HashMap<String, Stored> = HashMap::new();
    for item in items {
        let stored = stored_item(item).ok_or_else(|| {
            format!(
                "KiCad read back an item that is not a readable track, arc or via ({})",
                item.type_url
            )
        })?;
        if removed.contains(&stored.kiid) {
            return Err(format!(
                "the {} {}, which this call removed, is still on the board",
                stored.kind.noun(),
                stored.kiid
            ));
        }
        if !created.contains(stored.kiid.as_str()) {
            return Err(format!(
                "KiCad read back {}, which this call did not create",
                stored.kiid
            ));
        }
        let kiid = stored.kiid.clone();
        if by_kiid.insert(kiid.clone(), stored).is_some() {
            return Err(format!("KiCad read back {kiid} twice"));
        }
    }
    requested
        .iter()
        .zip(kiids)
        .map(|(request, kiid)| {
            let stored = by_kiid.remove(kiid).ok_or_else(|| {
                format!(
                    "{} ({kiid}) is not on the board after the commit, though KiCad reported \
                     creating it",
                    request.label
                )
            })?;
            if stored.kind != request.kind {
                return Err(format!(
                    "{} ({kiid}) reads back as {}, not {}",
                    request.label,
                    stored.kind.noun(),
                    request.kind.noun()
                ));
            }
            Ok(stored)
        })
        .collect()
}

fn kiids_of(removed: &[Removed]) -> Vec<String> {
    removed.iter().map(|item| item.held.kiid.clone()).collect()
}

/// KiCad's text of each of these items on the board it holds, by KIID; none is
/// asked for no item. The text has the settings KiCad's message of an item does
/// not carry.
fn held_blocks(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    kiids: &[String],
) -> anyhow::Result<HashMap<String, String>> {
    if kiids.is_empty() {
        return Ok(HashMap::new());
    }
    let board = client.save_document_to_string_in(document)?;
    Ok(item_blocks(&board, kiids)
        .into_iter()
        .map(|(kiid, start, end)| (kiid, board[start..end].to_string()))
        .collect())
}

/// What a lookup finds amiss on the board after a batch was taken back.
struct NotUndone {
    /// Items the batch created that are still there.
    left: Vec<String>,
    /// Items the batch removed that are not there as they were.
    missing: Vec<String>,
}

impl NotUndone {
    /// Looks up the `created` items and the `removed` ones.
    fn read(
        client: &KiCadIpcClient,
        document: DocumentSpecifier,
        created: &[String],
        removed: &[Removed],
    ) -> anyhow::Result<Self> {
        let mut missing = kiids_of(removed);
        let mut left = Vec::new();
        for mut item in client.get_items_by_id_in(document, &[created, &missing].concat())? {
            let stored = stored_item(&item);
            if let Some(stored) = &stored {
                client.keep_unread_fields_of(&stored.kiid, &mut item)?;
            }
            match stored {
                Some(stored) if removed.iter().any(|was| was.message == item) => {
                    missing.retain(|kiid| *kiid != stored.kiid);
                }
                Some(stored) if missing.contains(&stored.kiid) => {}
                Some(stored) => left.push(stored.kiid),
                None => left.push(format!("an unreadable {}", item.type_url)),
            }
        }
        Ok(Self { left, missing })
    }

    fn is_nothing(&self) -> bool {
        self.left.is_empty() && self.missing.is_empty()
    }

    /// The missing items, as they end a sentence on those left.
    fn missing_text(&self) -> String {
        match self.missing.len() {
            0 => String::new(),
            count => format!(", and {count} item(s) it was to remove are not there as they were"),
        }
    }

    fn kiids(self) -> Vec<String> {
        [self.left, self.missing].concat()
    }
}

fn no_net(net: &str) -> String {
    format!("the board has no net '{net}'")
}

fn net_text(net: &str) -> String {
    if net.is_empty() {
        "no net".to_string()
    } else {
        format!("net '{net}'")
    }
}

// ─── The refusals ─────────────────────────────────────────────────────────────

const STALE_PLAN: &str = "The plan revision is stale: the plan, an item it removes, the board's nets or layers, or \
     the board KiCad holds changed since the dry run. Nothing was written; run the dry run again \
     and apply its plan_revision.";

const STALE_GRADED_PLAN: &str = "The plan revision is stale: the board KiCad holds or its project's rules or text variables changed since \
     plan_routed_board_import graded the routed board against them. Nothing was written; plan \
     the import again and apply its plan_revision.";

fn no_kept_plan() -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: "expected_plan_revision".to_string(),
            reason: format!(
                "names no plan this server keeps: tracks, arcs, vias, remove and file were \
                 omitted, and only the last {KEPT_PLANS} dry runs of this server process are kept"
            ),
        },
        "apply_copper has no dry-run plan with that revision: the server may have restarted, \
         the plan may have given way to newer dry runs, or the dry run went to another server \
         process. Nothing was sent to KiCad; send tracks, arcs, vias and remove with the \
         revision, or dry-run again. A plan from a file is sent as file. For one of \
         plan_routed_board_import, run that tool again.",
    )
}

/// `file` does not hold what the dry run whose revision is given read.
fn changed_file(file: &PlanFile) -> CallToolResult {
    crate::tools::stale_plan_result(
        &file.path,
        &format!(
            "The plan file {} is not as the dry run read it: it changed or is gone since, or that \
             dry run was of another plan. Nothing was sent to KiCad; run the dry run again and \
             apply its plan_revision.",
            file.shown()
        ),
    )
}

/// Nothing from this call remains on the board, and here is why.
fn blocked(summary: &str, reasons: Vec<String>, restored: &str) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "apply_copper".to_string(),
            reasons: reasons.clone(),
        },
        format!(
            "apply_copper refused: {summary}: {}. {restored}",
            reasons.join("; ")
        ),
    )
}

/// The board may hold some of this call's items, or lack some it was to
/// remove (`removals`): the caller inspects these KIIDs before doing anything
/// else.
fn uncertain(
    board_path: &Path,
    reason: String,
    kiids: &[String],
    removals: bool,
) -> CallToolResult {
    let reason = format!("{reason}; inspect these items: {}", kiids.join(", "));
    let restore = if removals {
        format!(
            " An item it was to remove that is missing or not as it was comes back with KiCad's \
             Edit > Undo while this call's steps, '{UNDO_DESCRIPTION}' and \
             '{ROLLBACK_DESCRIPTION}', are the latest. Undo no other edit for it: under a later \
             one, create the item again."
        )
    } else {
        String::new()
    };
    CallToolResult::error_kind(
        ToolErrorKind::MutationOutcomeUncertain {
            operation: "apply_copper".to_string(),
            path: board_path.display().to_string(),
            reason: reason.clone(),
        },
        format!(
            "apply_copper could not confirm what the board KiCad holds now contains: {reason}. \
             Do not repeat the call: inspect those UUIDs on the live board (query_traces, \
             query_vias, and query_pcb_items for arcs), remove or keep them, then dry-run \
             again.{restore}"
        ),
    )
}

/// The copper check found conflicts the caller did not allow. Nothing was
/// sent to KiCad but reads.
fn conflicts_refused(check: &PlannedCheck, file: Option<&PlanFile>) -> CallToolResult {
    let reasons = check.conflict_reasons();
    let more = reasons.len().saturating_sub(LISTED_FAULTS);
    let message = format!(
        "apply_copper refused: {count} copper conflict{plural}: {listed}{more}. Nothing was \
         written. KiCad can store an item that touches a pad on the pad's net, and copper \
         of two nets that touch is one short. Move those items clear, or pass \
         allow_copper_conflicts: true to apply anyway and remove that copper next.",
        count = reasons.len(),
        plural = if reasons.len() == 1 { "" } else { "s" },
        listed = reasons
            .iter()
            .take(LISTED_FAULTS)
            .cloned()
            .collect::<Vec<_>>()
            .join("; "),
        more = if more > 0 {
            format!("; and {more} more")
        } else {
            String::new()
        },
    );
    let mut body = json!({
        "message": message,
        "error": ToolErrorKind::PlanBlocked {
            operation: "apply_copper".to_string(),
            reasons,
        },
        "copper_check": check.report(),
    });
    if let Some(file) = file {
        body["file"] = json!(file.shown());
    }
    CallToolResult {
        content: vec![ToolContent::Text {
            text: body.to_string(),
        }],
        is_error: true,
    }
}

// ─── The DRC on a copy ────────────────────────────────────────────────────────

/// How many of the plan's DRC findings a dry run lists, as many as the SES
/// import's candidate DRC lists.
const DRC_FINDINGS_LIMIT: usize = 50;

/// What the call answers once KiCad's binding is released: its result, or a
/// dry run's to complete with the DRC on a copy.
enum Live {
    Done(CallToolResult),
    Drc(Box<DrcCopy>),
}

/// A dry run's answer, its plan, and KiCad's nets and text of the board.
struct DrcCopy {
    answer: Value,
    plan: Plan,
    nets: Vec<IpcNet>,
    board_text: String,
}

/// KiCad's text of the board without the plan's removed items and with its new
/// ones added before its closing parenthesis, a line each, and each new item's
/// label by the UUID it is written with: one derived from its label and text,
/// so a finding names the item it was written for. `None` when the text does
/// not end in a parenthesis or lacks an item to remove.
fn candidate_text(board: &str, plan: &Plan) -> Option<(String, HashMap<String, String>)> {
    let board = without_items(board, plan.removed_kiids())?;
    let mut text = board.trim_end().strip_suffix(')')?.to_string();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let mut planned = HashMap::new();
    for (label, item) in plan.item_texts() {
        let digest = Sha256::new()
            .chain_update(label.as_bytes())
            .chain_update([0])
            .chain_update(item.as_bytes())
            .finalize();
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&digest[..16]);
        let uuid = uuid::Builder::from_random_bytes(bytes)
            .into_uuid()
            .to_string();
        text.push_str(&format!("\t{item} (uuid {}))\n", quote(&uuid)));
        planned.insert(uuid, label);
    }
    text.push_str(")\n");
    Some((text, planned))
}

/// The board text without the tracks, arcs and vias with these KIIDs; `None`
/// when it lacks one of them.
fn without_items(board: &str, kiids: Vec<String>) -> Option<Cow<'_, str>> {
    if kiids.is_empty() {
        return Some(Cow::Borrowed(board));
    }
    let blocks = item_blocks(board, &kiids);
    if blocks.len() != kiids.len() {
        return None;
    }
    let mut edits = Vec::with_capacity(blocks.len());
    for (_, start, _) in blocks {
        let (start, end) = find_block_with_leading_whitespace(board, start)?;
        edits.push(SexpEdit::delete(start, end));
    }
    Some(Cow::Owned(apply_edits(board.to_string(), edits)))
}

/// Where the board text holds each of the tracks, arcs and vias with these
/// KIIDs: its KIID, start and end.
fn item_blocks(board: &str, kiids: &[String]) -> Vec<(String, usize, usize)> {
    let mut kiids: HashSet<&str> = kiids.iter().map(String::as_str).collect();
    let mut blocks = Vec::with_capacity(kiids.len());
    for (start, end) in find_direct_child_blocks(board, "kicad_pcb") {
        let block = &board[start..end];
        if matches!(block_tag(block), Some("segment" | "arc" | "via"))
            && let Ok(item) = copperpour_sexp::parse_sexp(block)
            && let Some(uuid) = item.find_str("uuid")
            && kiids.remove(uuid)
        {
            blocks.push((uuid.to_string(), start, end));
        }
    }
    blocks
}

/// kicad-cli's DRC of `text`, written to a temporary file removed when the
/// check ends, under the rules of `board_path`'s project, with the zones
/// refilled and no schematic parity test. `findings` is
/// [`cli::ExcludedFindings::Include`] or its variant for each track error: a
/// connection the project excludes is missing all the same, and KiCad counts
/// it towards its limit.
async fn check_copy(
    cli_path: &str,
    board_path: &Path,
    text: &str,
    skip_creepage: bool,
    findings: cli::ExcludedFindings,
) -> anyhow::Result<cli::DrcReport> {
    let dir = tempfile::tempdir().context("create a directory for the board's copy")?;
    let copy = dir
        .path()
        .join(board_path.file_name().unwrap_or("board.kicad_pcb".as_ref()));
    std::fs::write(&copy, text)
        .with_context(|| format!("write the board's copy {}", copy.display()))?;
    cli::run_drc_as_project_with(
        cli_path,
        &copy,
        board_path,
        skip_creepage,
        true,
        findings,
        false,
    )
    .await
}

/// The dry run's answer with the DRC of a copy of the board with the plan
/// carried out, beside one of the board as it is, which tells the connections the
/// plan breaks from those missing already. A DRC that cannot run is an error, as
/// it is to `run_drc`.
async fn checked_on_copy(
    cli_path: &str,
    board_path: &Path,
    copy: DrcCopy,
    skip_creepage: bool,
) -> anyhow::Result<CallToolResult> {
    const NOT_RUN: &str = "the DRC of the board's copy could not run";
    let DrcCopy {
        mut answer,
        plan,
        nets,
        board_text,
    } = copy;
    let (text, planned) = candidate_text(&board_text, &plan).with_context(|| {
        format!(
            "{NOT_RUN}: KiCad's text of the board does not end in a parenthesis or lacks an item \
             to remove"
        )
    })?;
    let findings = cli::ExcludedFindings::Include;
    let (unchanged, report) = tokio::try_join!(
        check_copy(cli_path, board_path, &board_text, skip_creepage, findings),
        check_copy(cli_path, board_path, &text, skip_creepage, findings),
    )
    .context(NOT_RUN)?;
    let mut drc = drc_json(&report, &planned);
    let before = missing_connections(&unchanged, &board_text);
    let after = missing_connections(&report, &text);
    let (opened, unknown) = nets_opened(&before, &after, &plan, &nets);
    drc["nets_opened"] = json!(opened);
    drc["nets_opened_complete"] = json!(unknown.is_none());
    drc["nets_opened_diagnostic"] = json!(unknown);
    let open = open_nets(after, &plan);
    drc["open_nets"] = open
        .counts
        .iter()
        .map(|(net, count)| json!({ "net": net, "unconnected_count": count }))
        .collect();
    drc["open_nets_complete"] = json!(open.incomplete.is_none());
    drc["open_nets_diagnostic"] = json!(open.incomplete);
    answer["drc"] = drc;
    Ok(CallToolResult::json(&answer))
}

/// The DRC's findings that name a planned item, worst first, each planned item
/// named by its label (`planned`) in place of the UUID it has on the copy
/// alone, and the rules KiCad stopped recording at its limit, of which a
/// finding naming a planned item may be missing.
fn drc_json(report: &cli::DrcReport, planned: &HashMap<String, String>) -> Value {
    let names_planned = |item: &cli::ReportItem| {
        item.uuid
            .as_ref()
            .is_some_and(|uuid| planned.contains_key(uuid))
    };
    let mut findings: Vec<&cli::DrcViolation> = report
        .all()
        .filter(|finding| finding.exclusion_comment.is_none())
        .filter(|finding| finding.items.iter().any(names_planned))
        .collect();
    findings
        .sort_by_key(|finding| std::cmp::Reverse(crate::tools::severity_rank(&finding.severity)));
    let bounded = crate::tools::BoundedList::new(&findings, DRC_FINDINGS_LIMIT);
    json!({
        "finding_count": bounded.count,
        "shown": bounded.shown,
        "truncated": bounded.truncated,
        "findings": bounded
            .items
            .iter()
            .map(|finding| finding_json(finding, planned))
            .collect::<Vec<_>>(),
        "rules_at_kicad_limit": crate::tools::drc::rules_at_kicad_limit(report),
        "zones_refilled": true,
        "project_rules_applied": true,
        "creepage_skipped": report.creepage_skipped,
    })
}

/// A finding, each planned item in it named by its label in place of the UUID
/// it has on the copy alone.
fn finding_json(finding: &cli::DrcViolation, planned: &HashMap<String, String>) -> Value {
    let mut listed = crate::tools::drc::drc_finding_json(finding);
    for item in listed["items"].as_array_mut().into_iter().flatten() {
        let Some(item) = item.as_object_mut() else {
            continue;
        };
        let label = item
            .get("uuid")
            .and_then(Value::as_str)
            .and_then(|uuid| planned.get(uuid));
        if let Some(label) = label {
            item.remove("uuid");
            item.insert("planned".to_string(), json!(label));
        }
    }
    listed
}

/// The nets KiCad's DRC of a copy still finds missing connections of.
#[derive(Debug, PartialEq)]
struct OpenNets {
    /// How many missing connections of each such net the report lists.
    counts: BTreeMap<String, usize>,
    /// The names among those the report counts that KiCad shows for two nets
    /// of the board, as `/a/b` for `/a/b` and `/a{slash}b`: which of the two
    /// misses the connection is not known.
    shared: BTreeSet<String>,
    /// Why another net, or more connections of these, can be missing from
    /// `counts`; `None` when the report accounts for all of them.
    incomplete: Option<String>,
}

/// Which of the plan's nets the DRC of the copy, `text`, finds unconnected.
///
/// A missing connection is counted on the net KiCad's descriptions of its
/// items name, not the one the copy's text gives them: KiCad can move copper,
/// planned or already on the board, onto the net of the copper it touches. An
/// empty list is not proof on its own. KiCad writes the same empty
/// `unconnected_items` when the project ignores the check, which only
/// `ignored_checks` tells, and stops recording at its limit.
///
/// A pad keeps its net, so a gap between two pads is always on the right one.
/// Where items of the plan on two nets touch, a via, track or arc with no pad
/// can move away with its gap; an apply finds that and removes the batch.
fn open_nets(mut open: OpenNets, plan: &Plan) -> OpenNets {
    let unclear = open.shared_of(plan);
    open.counts = plan
        .net_names()
        .into_iter()
        .filter(|net| !unclear.contains(&unescape(net)))
        .filter_map(|net| Some((net.to_string(), *open.counts.get(&unescape(net))?)))
        .collect();
    open.incomplete = open.incomplete.or_else(|| shown_alike(&unclear));
    open
}

/// The nets outside the plan that miss more connections on the copy, `after`,
/// than on the board as it is, `before`, the largest gain first, then by name,
/// and why another one can be missing from them. A plan opens such a net
/// where its copper cuts a zone's fill. When KiCad's list of the board as it is
/// was cut short, a gap can be old and not in it, so no net is named.
fn nets_opened(
    before: &OpenNets,
    after: &OpenNets,
    plan: &Plan,
    nets: &[IpcNet],
) -> (Vec<Value>, Option<String>) {
    if let Some(reason) = &before.incomplete {
        return (
            Vec::new(),
            Some(format!("for the board as it is, {reason}")),
        );
    }
    let was = |shown: &String| before.counts.get(shown).copied().unwrap_or(0);
    let gained = after.counts.iter().filter(|(shown, is)| **is > was(shown));
    let (unclear, gained): (Vec<_>, Vec<_>) =
        gained.partition(|(shown, _)| after.shared.contains(*shown));
    // The plan can close as many gaps of its own net as it opens of one shown alike.
    let mut unclear: BTreeSet<String> = unclear
        .into_iter()
        .map(|(shown, _)| shown.clone())
        .collect();
    unclear.extend(after.shared_of(plan));
    let planned: BTreeSet<String> = plan.net_names().into_iter().map(unescape).collect();
    let names: HashMap<String, &str> = nets
        .iter()
        .map(|net| (unescape(&net.name), net.name.as_str()))
        .collect();
    let mut opened: Vec<_> = gained
        .into_iter()
        .filter(|(shown, _)| !planned.contains(*shown))
        .map(|(shown, is)| (names.get(shown).copied().unwrap_or(shown), was(shown), *is))
        .collect();
    // Stable: nets that gained the same stay in name order.
    opened.sort_by_key(|(_, was, is)| std::cmp::Reverse(is - was));
    let rows = opened
        .into_iter()
        .map(|(net, was, is)| {
            json!({ "net": net, "unconnected_count_before": was, "unconnected_count_after": is })
        })
        .collect();
    (
        rows,
        after.incomplete.clone().or_else(|| shown_alike(&unclear)),
    )
}

impl OpenNets {
    /// The [`shared`](Self::shared) names that nets of the plan have.
    fn shared_of(&self, plan: &Plan) -> BTreeSet<String> {
        plan.net_names()
            .into_iter()
            .map(unescape)
            .filter(|shown| self.shared.contains(shown))
            .collect()
    }
}

/// Why a gap on these names is on no known net; `None` when there are none.
fn shown_alike(names: &BTreeSet<String>) -> Option<String> {
    let names: Vec<String> = names.iter().map(|net| format!("'{net}'")).collect();
    (!names.is_empty()).then(|| {
        format!(
            "KiCad shows two nets of the board as {}, so which one misses a connection is not known",
            names.join(" and as ")
        )
    })
}

/// Every net of `text` the DRC of it finds unconnected, as [`open_nets`] reads
/// them but named as KiCad shows a net, `/a/b` for `/a{slash}b`.
fn missing_connections(report: &cli::DrcReport, text: &str) -> OpenNets {
    const CHECK: &str = "unconnected_items";
    let unknown = |reason: &str| OpenNets {
        counts: BTreeMap::new(),
        shared: BTreeSet::new(),
        incomplete: Some(reason.to_string()),
    };
    let Some(missing) = &report.unconnected_items else {
        return unknown("kicad-cli's report has no unconnected_items list");
    };
    let Some(ignored) = &report.ignored_checks else {
        return unknown(
            "kicad-cli's report does not say which checks the project ignores, so \
             unconnected_items may have been one of them",
        );
    };
    if ignored.iter().any(|check| check.key == CHECK) {
        return unknown("the project's rule severities ignore unconnected_items");
    }
    let Ok(copy) = copperpour_sexp::parse_sexp(text) else {
        return unknown("KiCad's text of the board could not be parsed to read its nets");
    };
    let mut nets = BTreeSet::new();
    let mut shared = BTreeSet::new();
    for net in copperpour_sexp::net::collect_net_keys(&copy) {
        let shown = unescape(&net);
        if !nets.insert(shown.clone()) {
            shared.insert(shown);
        }
    }
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut unread = 0;
    for connection in missing {
        match connection_net(connection, &nets) {
            Some(net) => *counts.entry(net.to_string()).or_default() += 1,
            None => unread += 1,
        }
    }
    shared.retain(|net| counts.contains_key(net));
    let incomplete = if crate::tools::drc::rules_at_kicad_limit(report).contains_key(CHECK) {
        Some("KiCad stopped recording unconnected_items at its limit".to_string())
    } else if unread > 0 {
        Some(format!(
            "the net of {unread} missing connection{} could not be read",
            if unread == 1 { "" } else { "s" }
        ))
    } else {
        None
    };
    OpenNets {
        counts,
        shared,
        incomplete,
    }
}

/// The one net, of the board's `nets` as KiCad shows them, that the items of a
/// missing connection are on; `None` when they name none or disagree.
fn connection_net<'a>(
    connection: &cli::DrcViolation,
    nets: &'a BTreeSet<String>,
) -> Option<&'a str> {
    let mut named = connection
        .items
        .iter()
        .filter_map(|item| described_net(&item.description, nets));
    let net = named.next()?;
    named.all(|other| other == net).then_some(net)
}

/// The net a description such as `Pad 1 [/D[0]] of U1 on F.Cu` names. A net
/// name can hold brackets itself, so it is the longest of `nets` the text has
/// in brackets, not what stands between the first pair. `None` when another is
/// named beside it, as in `Zone 'GND [AGND]' [GND] on F.Cu`: the text has more
/// in it than the net, a zone's own name among them, and does not tell which.
fn described_net<'a>(description: &str, nets: &'a BTreeSet<String>) -> Option<&'a str> {
    let names = |text: &str, net: &str| text.contains(&format!("[{net}]"));
    let net = nets
        .iter()
        .filter(|net| names(description, net))
        .max_by_key(|net| net.len())?;
    let rest = description.replace(&format!("[{net}]"), " ");
    (!nets.iter().any(|other| names(&rest, other))).then_some(net)
}

// ─── The handler ──────────────────────────────────────────────────────────────

async fn handle_apply_copper(args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let dry_run = match &args["dry_run"] {
        Value::Null => true,
        Value::Bool(dry_run) => *dry_run,
        _ => return Ok(invalid_arg("dry_run", "must be a boolean")),
    };
    let expected = match &args["expected_plan_revision"] {
        Value::Null => None,
        Value::String(revision) => Some(revision.clone()),
        _ => return Ok(invalid_arg("expected_plan_revision", "must be a string")),
    };
    let allow_copper_conflicts = match &args["allow_copper_conflicts"] {
        Value::Null => false,
        Value::Bool(allow) => *allow,
        _ => return Ok(invalid_arg("allow_copper_conflicts", "must be a boolean")),
    };
    let drc = match &args["drc"] {
        Value::Null => false,
        Value::Bool(drc) => *drc,
        _ => return Ok(invalid_arg("drc", "must be a boolean")),
    };
    let skip_creepage = match &args["skip_creepage"] {
        Value::Null => false,
        Value::Bool(skip) => *skip,
        _ => return Ok(invalid_arg("skip_creepage", "must be a boolean")),
    };
    if drc && !dry_run {
        return Ok(invalid_arg(
            "drc",
            "checks a dry run only: the apply commits the plan its dry run checked",
        ));
    }
    if skip_creepage && !drc {
        return Ok(invalid_arg("skip_creepage", "applies only with drc"));
    }
    if !dry_run && expected.is_none() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "expected_plan_revision".to_string(),
                reason: "required when dry_run is false".to_string(),
            },
            "Apply requires the plan_revision returned by a current dry run. Nothing was sent \
             to KiCad.",
        ));
    }
    let limit = match response_limit(args, 50) {
        Ok(limit) => limit,
        Err(refusal) => return Ok(refusal),
    };
    let file = match &args["file"] {
        Value::Null => None,
        Value::String(file) => Some(Path::new(file)),
        _ => return Ok(invalid_arg("file", "must be a string")),
    };
    let in_call = PLAN_FIELDS.into_iter().find(|key| args.get(key).is_some());
    if let (Some(_), Some(key)) = (file, in_call) {
        return Ok(invalid_arg(
            "file",
            format!("holds the whole plan, so {key} cannot be given beside it"),
        ));
    }
    let kept = ctx.get_or_init_extension::<KeptPlans>();
    let kept_plan = expected
        .as_deref()
        .filter(|_| !dry_run)
        .and_then(|revision| kept.get(revision));
    let mut graded = None;
    let (request, live_path) = if !dry_run && file.is_none() && in_call.is_none() {
        let Some(plan) = kept_plan else {
            return Ok(no_kept_plan());
        };
        let live_path = crate::tools::canonical_or_raw(&board_path);
        if plan.board_path != live_path {
            return Ok(crate::tools::stale_plan_result(
                &board_path,
                "The kept plan belongs to a different board path. Nothing was sent to KiCad; \
                 run the dry run, or plan_routed_board_import, for this board and apply its \
                 plan_revision.",
            ));
        }
        if let Some(file) = &plan.request.file
            && !file.is_unchanged(&live_path)
        {
            return Ok(changed_file(file));
        }
        graded = plan.graded;
        (plan.request, live_path)
    } else {
        let request = match file {
            Some(file) => request_from_file(file, &board_path),
            None => parse_request(args).map_err(|faults| refusal(&faults, None)),
        };
        let request = match request {
            Ok(request) => request,
            Err(refusal) => return Ok(refusal),
        };
        // Known before KiCad is asked anything when the dry run's plan is kept,
        // and otherwise by the revision.
        if let Some(file) = &request.file
            && kept_plan.is_some_and(|kept| kept.request.file != request.file)
        {
            return Ok(changed_file(file));
        }
        let live_path = if dry_run {
            crate::tools::canonical_or_raw(&board_path)
        } else {
            board_path.clone()
        };
        (request, live_path)
    };

    let bound_path = live_path.clone();
    let outcome = with_bound_board_ipc_classified(ctx, &bound_path, move |client, document| {
        let apply = |client: &KiCadIpcClient| {
            apply_live(
                client,
                document,
                &live_path,
                &request,
                expected.as_deref().filter(|_| !dry_run),
                dry_run.then_some(&*kept),
                allow_copper_conflicts,
                drc,
                graded.as_deref(),
                limit,
            )
        };
        match graded {
            // A second apply must see the first one's copper, or it would lay
            // the whole import again on top. An edit made in KiCad between the
            // last read and the write stays possible.
            Some(_) => client.run_exclusive("CreateItems", apply),
            None => apply(client),
        }
    })
    .await?;
    Ok(match outcome {
        Ok(BoardBinding::Bound(Live::Done(result))) => result,
        Ok(BoardBinding::Bound(Live::Drc(copy))) => {
            checked_on_copy(&ctx.config.kicad_cli, &bound_path, *copy, skip_creepage).await?
        }
        Ok(BoardBinding::Unserved { absence, message }) => {
            crate::tools::ipc_unserved_result(absence, &message)
        }
        Err(failure) => failed("apply_copper", failure),
    })
}

/// The answer of `operation` when its work with KiCad failed.
fn failed(operation: &str, failure: copperpour_ipc::IpcFailure) -> CallToolResult {
    match failure {
        // Copperpour's own refusal: the copper check could not complete.
        copperpour_ipc::IpcFailure::Preflight(refusal) => {
            let kind =
                crate::tools::pcb_board::preflight_refusal_kind(operation, &refusal, |_, name| {
                    name.to_string()
                });
            crate::tools::pcb_board::preflight_refusal_result("copper batch", &refusal, Some(kind))
        }
        failure => ipc_failure_result(failure),
    }
}

/// The plan on the board KiCad holds, with its copper check, for a dry run,
/// which keeps it in `keep_in` and, with `drc`, hands on KiCad's text of the
/// board for the DRC on a copy; or, given the revision a dry run returned, the
/// batch in one commit, read back and guarded, when the check finds no
/// conflict or `allow_copper_conflicts` lets one through.
#[allow(clippy::too_many_arguments)]
fn apply_live(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    board_path: &Path,
    request: &Request,
    expected: Option<&str>,
    keep_in: Option<&KeptPlans>,
    allow_copper_conflicts: bool,
    drc: bool,
    graded: Option<&Path>,
    limit: usize,
) -> anyhow::Result<Live> {
    let nets = client.get_nets_in(document.clone())?;
    let enabled = client.get_enabled_layers_in(document.clone())?;
    let removed = read_removed(client, document.clone(), &nets, &request.remove)?;
    let plan = match (resolve(request, &nets, &enabled), removed) {
        (Ok(plan), Ok(removed)) => Plan { removed, ..plan },
        // The board had each net and layer of a graded plan, and the caller
        // never saw the items a fault would name.
        _ if graded.is_some() => {
            return Ok(Live::Done(crate::tools::stale_plan_result(
                board_path,
                STALE_GRADED_PLAN,
            )));
        }
        (plan, removed) => {
            let faults = [
                plan.err().unwrap_or_default(),
                removed.err().unwrap_or_default(),
            ];
            return Ok(Live::Done(refusal(&faults.concat(), request.file.as_ref())));
        }
    };
    let removed_vias: Vec<_> = plan
        .removed
        .iter()
        .filter(|item| item.held.kind == Kind::Via)
        .map(|item| item.held.kiid.clone())
        .collect();
    client.check_generated_vias_in(&document, &removed_vias)?;
    let copper = plan.planned_copper(|label| label);
    let removed = plan.removed_kiids().into_iter().collect();
    let check = |client: &KiCadIpcClient| {
        pcb_copper_check::check_planned(client, document.clone(), &copper, &removed)
    };
    let mut revision = plan_revision(&document, &nets, &enabled, &plan);
    if let Some(project_board) = graded {
        // The check first, so that what the plan is bound to is read last.
        let check = check(client)?;
        let on = GradedOn::read(client, document.clone(), project_board)?;
        revision = graded_revision(&revision, &on);
        if expected != Some(revision.as_str()) {
            return Ok(Live::Done(crate::tools::stale_plan_result(
                board_path,
                STALE_GRADED_PLAN,
            )));
        }
        return apply_checked(
            client,
            document,
            board_path,
            &plan,
            revision,
            &check,
            allow_copper_conflicts,
            None,
        )
        .map(Live::Done);
    }
    if keep_in.is_none() && expected != Some(revision.as_str()) {
        return Ok(Live::Done(crate::tools::stale_plan_result(
            board_path, STALE_PLAN,
        )));
    }
    let check = check(client)?;
    if let Some(kept) = keep_in {
        kept.keep(revision.clone(), board_path, request, None);
        let mut answer = plan_json(&plan, &revision, limit);
        answer["copper_check"] = check.report();
        if drc {
            let board_text = client.save_document_to_string_in(document)?;
            return Ok(Live::Drc(Box::new(DrcCopy {
                answer,
                plan,
                nets,
                board_text,
            })));
        }
        return Ok(Live::Done(CallToolResult::json(&answer)));
    }
    apply_checked(
        client,
        document,
        board_path,
        &plan,
        revision,
        &check,
        allow_copper_conflicts,
        Some(limit),
    )
    .map(Live::Done)
}

/// The batch in one commit, read back and guarded, when the copper check finds
/// no conflict or `allow_copper_conflicts` lets one through. The answer counts
/// every item and, given a `limit`, lists that many of each kind as read back.
#[allow(clippy::too_many_arguments)]
fn apply_checked(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    board_path: &Path,
    plan: &Plan,
    revision: String,
    check: &PlannedCheck,
    allow_copper_conflicts: bool,
    limit: Option<usize>,
) -> anyhow::Result<CallToolResult> {
    if check.has_conflicts() && !allow_copper_conflicts {
        return Ok(conflicts_refused(check, plan.file.as_ref()));
    }

    let requested = plan.requested();
    let items = plan.items();
    let removed = plan.removed_kiids();
    let blocks = held_blocks(client, document.clone(), &removed)?;
    // The batch is invisible until EndCommit, so an answer that arrives too
    // late can still be dropped and the board's snapshot compared, instead of
    // leaving an open commit of unknown outcome; the snapshot read is the
    // price.
    let mut stale = false;
    let mut unapplied = None;
    let mut removal_sent = false;
    let mut created = Vec::new();
    let committed = client.run_commit_recovering_in(document.clone(), UNDO_DESCRIPTION, |client| {
        // Another call's commit may have changed these since the revision was
        // compared, and the deletion goes by UUID alone, for a place too.
        let named: Vec<Removal> = removed.iter().cloned().map(Removal::Uuid).collect();
        let now = read_inside(read_removed(client, document.clone(), &[], &named))?;
        if !now.is_ok_and(|now| now == plan.removed) {
            stale = true;
            anyhow::bail!("an item to remove changed before the KiCad commit");
        }
        removal_sent = !removed.is_empty();
        client.delete_items_in(document.clone(), removed.clone())?;
        let results = client.create_items_in_reporting(document.clone(), items)?;
        created_kiids(&requested, &results)
            .inspect(|kiids| created.clone_from(kiids))
            .map_err(|answer| {
                let summary = format!(
                    "KiCad did not create the batch as planned ({} refused, {} unreadable)",
                    answer.refused.len(),
                    answer.unreadable.len()
                );
                unapplied = Some(answer);
                anyhow::anyhow!(summary)
            })
    });
    let kiids = match (committed, unapplied) {
        (Ok(kiids), _) => kiids,
        (Err(error), Some(answer)) => {
            return Ok(dropped(
                client,
                document,
                board_path,
                error,
                answer,
                &plan.removed,
            ));
        }
        (Err(error), None) if stale && error.downcast_ref::<IpcOutcomeUnknown>().is_none() => {
            return Ok(crate::tools::stale_plan_result(board_path, STALE_PLAN));
        }
        // Items may be gone with nothing else to say which.
        (Err(error), None)
            if removal_sent && error.downcast_ref::<IpcOutcomeUnknown>().is_some() =>
        {
            let unnamed = if created.is_empty() && !requested.is_empty() {
                ", and the UUIDs of its new items are not known: look for them where the plan \
                 puts them"
            } else {
                ""
            };
            return Ok(uncertain(
                board_path,
                format!(
                    "whether the batch was committed could not be confirmed ({error:#}){unnamed}"
                ),
                &[created, removed].concat(),
                true,
            ));
        }
        (Err(error), None) => return Err(error),
    };

    let touched = [kiids.as_slice(), &removed].concat();
    let items = match client.get_items_by_id_in(document.clone(), &touched) {
        Ok(items) => items,
        Err(error) => {
            return Ok(uncertain(
                board_path,
                format!("the batch was committed but could not be read back ({error:#})"),
                &touched,
                !removed.is_empty(),
            ));
        }
    };
    let stored = match read_back(&requested, &kiids, &removed, &items) {
        Ok(stored) => stored,
        Err(reason) => {
            let reason = format!(
                "the batch was committed but its read-back does not account for it: \
                 {reason}"
            );
            return Ok(uncertain(board_path, reason, &touched, !removed.is_empty()));
        }
    };

    let moved: Vec<String> = requested
        .iter()
        .zip(&stored)
        .filter(|(request, stored)| stored.net != request.net)
        .map(|(request, stored)| {
            format!(
                "{} ({} {}, {}): KiCad stored it on {}, not '{}'",
                request.label,
                request.kind.noun(),
                request.place,
                stored.kiid,
                net_text(&stored.net),
                request.net
            )
        })
        .collect();
    if !moved.is_empty() {
        return Ok(remove_batch(
            client,
            document,
            board_path,
            &kiids,
            &plan.removed,
            &blocks,
            moved,
        ));
    }

    let of = |kind| {
        stored
            .iter()
            .filter(|stored| stored.kind == kind)
            .map(|stored| stored.report.clone())
            .collect::<Vec<_>>()
    };
    let rows = [of(Kind::Track), of(Kind::Arc), of(Kind::Via)];
    let undoes = if plan.removed.is_empty() {
        "removes the whole batch"
    } else {
        "removes the new items and puts the removed ones back"
    };
    let mut answer = json!({
        "dry_run": false,
        "plan_revision": revision,
        "source": "ipc_readback",
        "undo": format!(
            "One KiCad undo step ('{UNDO_DESCRIPTION}') {undoes}. The board was not saved."
        ),
        "copper_check": check.report(),
    });
    list_items(&mut answer, plan, limit, rows);
    if check.has_conflicts() {
        let count = check.conflict_count();
        answer["warning"] = json!(format!(
            "Applied with {count} copper conflict{} because allow_copper_conflicts was set: \
             that copper touches copper of another net now. Remove or reroute it next.",
            if count == 1 { "" } else { "s" }
        ));
    }
    Ok(CallToolResult::json(&answer))
}

/// KiCad created only part of the batch: the commit was dropped, so check
/// that what it did create is gone and what it was to remove still there.
fn dropped(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    board_path: &Path,
    error: anyhow::Error,
    answer: Unapplied,
    removed: &[Removed],
) -> CallToolResult {
    let touched = [answer.staged.as_slice(), &kiids_of(removed)].concat();
    let mut reasons = answer.refused;
    reasons.extend(answer.unreadable);
    if error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
        return uncertain(
            board_path,
            format!(
                "KiCad did not create the batch as planned ({}), and dropping its commit could \
                 not be confirmed ({error:#})",
                reasons.join("; ")
            ),
            &touched,
            !removed.is_empty(),
        );
    }
    match NotUndone::read(client, document, &answer.staged, removed) {
        Ok(amiss) if amiss.is_nothing() => blocked(
            "KiCad did not create the batch as planned",
            reasons,
            &format!(
                "The commit was dropped, and a lookup of the {} item(s) KiCad did create finds \
                 none of them{}, so the board holds nothing from this call. Fix or remove those \
                 items, then dry-run again.",
                answer.staged.len(),
                match removed.len() {
                    0 => String::new(),
                    count => format!(" and all {count} item(s) it was to remove as they were"),
                }
            ),
        ),
        Ok(amiss) => uncertain(
            board_path,
            format!(
                "KiCad did not create the batch as planned ({}); its commit was dropped, but a \
                 lookup still finds {} of the {} item(s) it did create{}",
                reasons.join("; "),
                amiss.left.len(),
                answer.staged.len(),
                amiss.missing_text()
            ),
            &amiss.kiids(),
            !removed.is_empty(),
        ),
        Err(lookup) => uncertain(
            board_path,
            format!(
                "KiCad did not create the batch as planned ({}); its commit was dropped, but \
                 whether the items it created are gone could not be read ({lookup:#})",
                reasons.join("; ")
            ),
            &touched,
            !removed.is_empty(),
        ),
    }
}

/// KiCad stored some of the batch on other nets: remove all of it in a second
/// commit and put the items it had removed back, then check the board holds
/// them again and none of the batch. An item is put back outside any group it
/// was in: KiCad 10.0.6 takes a deleted item out of its group
/// (`BOARD_COMMIT::Push`, `pcbnew/board_commit.cpp`), and its message of the
/// item does not name one. Nor does that message carry every setting (before
/// 10.0.7: a track's or arc's solder mask, a via's free flag and teardrops;
/// `Serialize` in `pcbnew/pcb_track.cpp`), so each item put back must also
/// read in KiCad's board text as `blocks` had it.
fn remove_batch(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    board_path: &Path,
    kiids: &[String],
    removed: &[Removed],
    blocks: &HashMap<String, String>,
    moved: Vec<String>,
) -> CallToolResult {
    // The first commit has left the KIIDs of the removed items free.
    let removal = client.run_commit(ROLLBACK_DESCRIPTION, |client| {
        client.delete_items_in(document.clone(), kiids.to_vec())?;
        let messages = removed.iter().map(|item| item.message.clone()).collect();
        client.create_items_in(document.clone(), messages)
    });
    let left = removal.and_then(|()| {
        let mut amiss = NotUndone::read(client, document.clone(), kiids, removed)?;
        let removed = kiids_of(removed);
        let now = held_blocks(client, document, &removed)?;
        for kiid in removed {
            let as_it_was = blocks
                .get(&kiid)
                .is_some_and(|was| now.get(&kiid) == Some(was));
            if !as_it_was && !amiss.missing.contains(&kiid) {
                amiss.missing.push(kiid);
            }
        }
        Ok(amiss)
    });
    let summary = format!(
        "KiCad stored {} of the {} created items on another net than requested (an end or via \
         touches copper of that net)",
        moved.len(),
        kiids.len()
    );
    let (put_back, found_back, putting_back) = match removed.len() {
        0 => Default::default(),
        count => (
            format!(", which put the {count} item(s) it had removed back"),
            " and each of those as it was, but outside any group it was in".to_string(),
            format!(" and putting the {count} item(s) it had removed back"),
        ),
    };
    match left {
        Ok(amiss) if amiss.is_nothing() => blocked(
            &summary,
            moved,
            &format!(
                "The whole batch was removed again in a second commit{put_back}, and a lookup \
                 finds none of its items{found_back}, so the board holds nothing from this call \
                 (KiCad's undo history holds both commits). Move those items clear of the other \
                 nets' copper, or give them the net KiCad chose, then dry-run again."
            ),
        ),
        Ok(amiss) => uncertain(
            board_path,
            format!(
                "{summary}: {}. Removing the batch again{putting_back} was answered, but a \
                 lookup still finds {} of its {} items{}",
                moved.join("; "),
                amiss.left.len(),
                kiids.len(),
                amiss.missing_text()
            ),
            &amiss.kiids(),
            !removed.is_empty(),
        ),
        Err(error) => uncertain(
            board_path,
            format!(
                "{summary}: {}. Removing the batch again{putting_back} could not be confirmed \
                 ({error:#})",
                moved.join("; ")
            ),
            &[kiids, &kiids_of(removed)].concat(),
            !removed.is_empty(),
        ),
    }
}

/// The checks that need no KiCad, and the plan revision, against KiCad
/// 10.0.8's recorded net table and layers for the repro board
/// (`tests/fixtures/issue_95_ipc.README.md`).
#[cfg(test)]
mod plan_tests {
    use super::*;
    use copperpour_ipc::IpcLayer;

    const NETS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_95_nets.ipc.bin");
    const ENABLED_LAYERS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_95_enabled_layers.ipc.bin");
    const READ_BACK: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_95_readback.ipc.bin");
    /// The four-layer board's layers and its two blind vias, F.Cu-In1.Cu at
    /// (146, 90) and In2.Cu-B.Cu at (140, 90), as KiCad 10.0.8 answered for
    /// them (`tests/fixtures/issue_96_layers_ipc.README.md`).
    const FOUR_LAYERS: &[u8] = include_bytes!(
        "../../../copperpour-core/tests/fixtures/issue_96_layers_enabled_layers.ipc.bin"
    );
    const BLIND_VIAS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_layers_vias.ipc.bin");

    /// KiCad's net table, read as `get_nets_in` reads it.
    fn nets() -> Vec<IpcNet> {
        kiapi::board::commands::NetsResponse::decode(NETS)
            .unwrap()
            .nets
            .into_iter()
            .map(|net| IpcNet {
                name: net.name,
                netcode: net.code.map_or(0, |code| code.value),
            })
            .collect()
    }

    /// KiCad's enabled layers, read as `get_enabled_layers_in` reads them.
    fn enabled() -> IpcEnabledLayers {
        enabled_layers(ENABLED_LAYERS)
    }

    fn four_layers() -> IpcEnabledLayers {
        enabled_layers(FOUR_LAYERS)
    }

    fn enabled_layers(recorded: &[u8]) -> IpcEnabledLayers {
        let answer = kiapi::board::commands::BoardEnabledLayersResponse::decode(recorded).unwrap();
        IpcEnabledLayers {
            copper_layer_count: answer.copper_layer_count,
            layers: answer
                .layers
                .iter()
                .map(|&id| IpcLayer {
                    name: String::new(),
                    id,
                    kind: String::new(),
                    display_name: None,
                })
                .collect(),
        }
    }

    fn document(path: &str) -> DocumentSpecifier {
        crate::tools::pcb_board::board_mock::board_document(path)
    }

    fn track(start: (f64, f64), end: (f64, f64), width: f64, layer: &str, net: &str) -> Value {
        json!({
            "start": { "x": start.0, "y": start.1 },
            "end": { "x": end.0, "y": end.1 },
            "width": width, "layer": layer, "net": net
        })
    }

    fn via(at: (f64, f64), drill: f64, size: f64, net: &str) -> Value {
        json!({ "position": { "x": at.0, "y": at.1 }, "drill": drill, "size": size, "net": net })
    }

    /// A via of `via_type` with the layers given, at (146, 90).
    fn spanned(via_type: &str, start: Option<&str>, end: Option<&str>) -> Value {
        let mut item = via((146.0, 90.0), 0.3, 0.6, "NET_C");
        item["via_type"] = json!(via_type);
        if let Some(start) = start {
            item["start_layer"] = json!(start);
        }
        if let Some(end) = end {
            item["end_layer"] = json!(end);
        }
        item
    }

    /// The recorded batch: T1 and T2 as tracks, V1 and V2 as vias.
    fn batch() -> Value {
        json!({
            "tracks": [
                track((130.0, 90.0), (135.0, 90.0), 0.25, "F.Cu", "NET_D"),
                track((95.0, 110.0), (99.175, 110.0), 0.25, "F.Cu", "NET_D"),
            ],
            "vias": [
                via((135.0, 90.0), 0.3, 0.6, "NET_D"),
                via((109.175, 95.0), 0.3, 0.6, "NET_D"),
            ]
        })
    }

    fn fields(faults: &[Fault]) -> Vec<&str> {
        faults.iter().map(|fault| fault.field.as_str()).collect()
    }

    /// A NET_C arc 0.25 mm wide.
    fn arc(start: (f64, f64), mid: (f64, f64), end: (f64, f64), layer: &str) -> Value {
        let mut item = track(start, end, 0.25, layer, "NET_C");
        item["mid"] = json!({ "x": mid.0, "y": mid.1 });
        item
    }

    /// The four-layer board's NET_C arc on F.Cu, `37d64abc`
    /// (`tests/fixtures/issue_96_layers_ipc.README.md`).
    fn recorded_arc() -> Value {
        arc((153.5, 91.0), (155.0, 90.0), (156.5, 91.0), "F.Cu")
    }

    fn plan_of(args: &Value) -> Plan {
        resolve(&parse_request(args).unwrap(), &nets(), &enabled()).unwrap()
    }

    fn revision_of(args: &Value, nets: &[IpcNet], enabled: &IpcEnabledLayers) -> String {
        let plan = resolve(&parse_request(args).unwrap(), nets, enabled).unwrap();
        plan_revision(&document("/boards/issue96.kicad_pcb"), nets, enabled, &plan)
    }

    #[test]
    fn each_fault_is_refused_under_the_field_that_has_it() {
        let ok_track = || track((1.0, 2.0), (3.0, 2.0), 0.25, "F.Cu", "NET_D");
        let ok_via = || via((1.0, 2.0), 0.3, 0.6, "NET_D");
        let with = |mut item: Value, key: &str, value: Value| {
            item[key] = value;
            item
        };
        let cases = [
            (
                json!({ "tracks": [with(ok_track(), "width", json!(0))] }),
                "tracks[0].width",
            ),
            (
                json!({ "tracks": [with(ok_track(), "width", json!(-0.1))] }),
                "tracks[0].width",
            ),
            // Positive, but 0.4 nm rounds to nothing.
            (
                json!({ "tracks": [with(ok_track(), "width", json!(0.0000004))] }),
                "tracks[0].width",
            ),
            (
                json!({ "vias": [with(ok_via(), "drill", json!(0))] }),
                "vias[0].drill",
            ),
            (
                json!({ "vias": [with(ok_via(), "size", json!(-0.6))] }),
                "vias[0].size",
            ),
            (
                json!({ "vias": [with(ok_via(), "drill", json!(0.6))] }),
                "vias[0].drill",
            ),
            (
                json!({ "vias": [with(ok_via(), "drill", json!(0.8))] }),
                "vias[0].drill",
            ),
            (
                json!({ "tracks": [track((1.0, 2.0), (1.0, 2.0), 0.25, "F.Cu", "NET_D")] }),
                "tracks[0].end",
            ),
            // Zero length once both ends are rounded to the nanometre.
            (
                json!({ "tracks": [track((1.0000001, 2.0), (1.0, 2.0), 0.25, "F.Cu", "NET_D")] }),
                "tracks[0].end",
            ),
            (
                json!({ "tracks": [with(ok_track(), "layer", json!("F.Cuu"))] }),
                "tracks[0].layer",
            ),
            (
                json!({ "tracks": [with(ok_track(), "layer", json!("F.SilkS"))] }),
                "tracks[0].layer",
            ),
            (
                json!({ "tracks": [with(ok_track(), "layer", json!("Edge.Cuts"))] }),
                "tracks[0].layer",
            ),
            (
                json!({ "tracks": [with(ok_track(), "net", json!(""))] }),
                "tracks[0].net",
            ),
            (
                json!({ "vias": [with(ok_via(), "net", json!(""))] }),
                "vias[0].net",
            ),
            (
                json!({ "tracks": [track((3000.0, 2.0), (3.0, 2.0), 0.25, "F.Cu", "NET_D")] }),
                "tracks[0].start.x",
            ),
            (
                json!({ "vias": [with(ok_via(), "position", json!(5))] }),
                "vias[0].position",
            ),
            (json!({ "vias": [ok_via(), 7] }), "vias[1]"),
        ];
        for (args, field) in cases {
            let faults = parse_request(&args).expect_err(&args.to_string());
            assert_eq!(fields(&faults), [field], "{args}");
        }
        // A good item next to them is not refused.
        assert!(parse_request(&json!({ "tracks": [ok_track()], "vias": [ok_via()] })).is_ok());
    }

    #[test]
    fn a_layer_name_is_checked_before_its_kind() {
        let reason = |layer: &str| {
            let args = json!({ "tracks": [track((1.0, 2.0), (3.0, 2.0), 0.25, layer, "NET_D")] });
            parse_request(&args).unwrap_err()[0].reason.clone()
        };
        // A name KiCad has no layer for never reaches KiCad as BL_UNDEFINED.
        assert!(
            reason("F.Cuu").contains("no KiCAD board layer"),
            "{}",
            reason("F.Cuu")
        );
        assert!(
            reason("F.SilkS").contains("not a copper layer"),
            "{}",
            reason("F.SilkS")
        );
    }

    #[test]
    fn only_the_last_eight_dry_runs_are_kept() {
        let kept = KeptPlans::default();
        for index in 0..9 {
            kept.keep(
                format!("r{index}"),
                Path::new("board.kicad_pcb"),
                &Request::default(),
                None,
            );
        }
        assert!(kept.get("r0").is_none());
        assert!(kept.get("r1").is_some());
        assert!(kept.get("r8").is_some());
    }

    #[test]
    fn an_empty_plan_is_refused() {
        for args in [
            json!({}),
            json!({ "tracks": [], "vias": [] }),
            json!({ "vias": null }),
        ] {
            assert_eq!(
                fields(&parse_request(&args).unwrap_err()),
                ["tracks"],
                "{args}"
            );
        }
    }

    #[test]
    fn every_fault_is_reported_at_once() {
        let faults = parse_request(&json!({
            "tracks": [
                track((1.0, 2.0), (3.0, 2.0), 0.0, "F.Cu", "NET_D"),
                track((1.0, 2.0), (3.0, 2.0), 0.25, "Top", "NET_D"),
            ],
            "vias": [via((1.0, 2.0), 0.6, 0.3, "NET_D")]
        }))
        .unwrap_err();
        assert_eq!(
            fields(&faults),
            ["tracks[0].width", "tracks[1].layer", "vias[0].drill"]
        );
        let result = refusal(&faults, None);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument")
        );
        let text = format!("{:?}", result.content);
        for field in fields(&faults) {
            assert!(text.contains(field), "{field} missing from {text}");
        }
    }

    #[test]
    fn lengths_are_rounded_to_the_nanometre_not_truncated() {
        let plan = plan_of(&json!({
            "tracks": [track((264.65, 99.175), (99.1750000004, 0.0), 0.2499999996, "B.Cu", "NET_A")],
            "vias": [via((-0.0000006, 10.0), 0.30000000001, 0.6, "NET_B")]
        }));
        let (track, code) = &plan.tracks[0];
        assert_eq!(track.start, (264_650_000, 99_175_000));
        assert_eq!(track.end, (99_175_000, 0));
        assert_eq!(track.width, 250_000);
        assert_eq!(track.layer, BoardLayer::BlBCu);
        assert_eq!(*code, 1);
        let (via, code) = &plan.vias[0];
        assert_eq!(via.position, (-1, 10_000_000));
        assert_eq!((via.drill, via.size), (300_000, 600_000));
        assert_eq!(*code, 2);

        // The items sent to KiCad carry those nanometres, not the builders'.
        let items = plan.items();
        let sent = kiapi::board::types::Track::decode(items[0].value.as_slice()).unwrap();
        assert_eq!(
            (sent.start, sent.end),
            (
                Some(Vector2 {
                    x_nm: 264_650_000,
                    y_nm: 99_175_000
                }),
                Some(Vector2 {
                    x_nm: 99_175_000,
                    y_nm: 0
                })
            )
        );
        assert_eq!(sent.width.unwrap().value_nm, 250_000);
        assert_eq!(sent.layer, BoardLayer::BlBCu as i32);
        let sent = kiapi::board::types::Via::decode(items[1].value.as_slice()).unwrap();
        assert_eq!(
            sent.position,
            Some(Vector2 {
                x_nm: -1,
                y_nm: 10_000_000
            })
        );
        let stack = sent.pad_stack.unwrap();
        assert_eq!(
            stack.drill.unwrap().diameter,
            Some(Vector2 {
                x_nm: 300_000,
                y_nm: 300_000
            })
        );
        assert_eq!(
            stack.copper_layers[0].size,
            Some(Vector2 {
                x_nm: 600_000,
                y_nm: 600_000
            })
        );
    }

    #[test]
    fn the_dry_run_plan_is_the_resolved_plan() {
        let plan = plan_of(&batch());
        let answer = plan_json(&plan, "sha256:x", 50);
        assert_eq!(answer["track_count"], 2);
        assert_eq!(answer["via_count"], 2);
        assert_eq!(
            answer["tracks"][1]["start"],
            json!({ "x": 95.0, "y": 110.0 })
        );
        assert_eq!(
            answer["tracks"][1]["end"],
            json!({ "x": 99.175, "y": 110.0 })
        );
        assert_eq!(answer["tracks"][1]["width"], json!(0.25));
        assert_eq!(answer["tracks"][1]["layer"], "F.Cu");
        // NET_D is net 4 in KiCad's recorded table.
        assert_eq!(answer["tracks"][1]["net_code"], 4);
        assert_eq!(
            answer["vias"][1]["position"],
            json!({ "x": 109.175, "y": 95.0 })
        );
        assert_eq!(answer["vias"][1]["drill"], json!(0.3));
        assert_eq!(answer["vias"][1]["size"], json!(0.6));
        assert_eq!(answer["vias"][1]["net_code"], 4);
        // A via given no type is a through via.
        assert_eq!(answer["vias"][1]["via_type"], "through");
        assert_eq!(answer["vias"][1]["start_layer"], "F.Cu");
        assert_eq!(answer["vias"][1]["end_layer"], "B.Cu");
    }

    #[test]
    fn a_via_span_must_be_its_types() {
        // (via_type, start_layer, end_layer, the field refused)
        let refused = [
            ("laser", Some("F.Cu"), Some("In1.Cu"), "via_type"),
            ("blind", None, None, "start_layer"),
            ("micro", Some("F.Cu"), None, "end_layer"),
            ("micro", Some("F.SilkS"), Some("In1.Cu"), "start_layer"),
            ("buried", Some("In1.Cu"), Some("In1.Cu"), "end_layer"),
            // KiCad reads a span with one end on F.Cu or B.Cu as blind and
            // one with neither as buried, and keeps a through via F.Cu to B.Cu.
            ("blind", Some("In1.Cu"), Some("In2.Cu"), "via_type"),
            ("blind", Some("F.Cu"), Some("B.Cu"), "via_type"),
            ("buried", Some("F.Cu"), Some("In2.Cu"), "via_type"),
            ("through", Some("F.Cu"), Some("In1.Cu"), "via_type"),
            ("through", Some("F.Cu"), None, "end_layer"),
        ];
        for (via_type, start, end, field) in refused {
            let args = json!({ "vias": [spanned(via_type, start, end)] });
            let faults = parse_request(&args).expect_err(&args.to_string());
            assert_eq!(fields(&faults), [format!("vias[0].{field}")], "{args}");
        }
        let args = json!({ "vias": [spanned("blind", Some("In1.Cu"), Some("In2.Cu"))] });
        let reason = &parse_request(&args).unwrap_err()[0].reason;
        assert!(
            reason.contains("In1.Cu to In2.Cu is not its span: a blind via has exactly one end"),
            "{reason}"
        );
    }

    #[test]
    fn a_via_span_is_taken_front_first() {
        use ViaType::{VtBlind, VtBuried, VtMicro, VtThrough};
        // (via_type, start_layer, end_layer, the type and span sent, front first)
        let accepted = [
            (None, None, None, VtThrough, "F.Cu", "B.Cu"),
            (None, Some("B.Cu"), Some("F.Cu"), VtThrough, "F.Cu", "B.Cu"),
            (
                Some("blind"),
                Some("In1.Cu"),
                Some("F.Cu"),
                VtBlind,
                "F.Cu",
                "In1.Cu",
            ),
            (
                Some("blind"),
                Some("B.Cu"),
                Some("In2.Cu"),
                VtBlind,
                "In2.Cu",
                "B.Cu",
            ),
            (
                Some("buried"),
                Some("In2.Cu"),
                Some("In1.Cu"),
                VtBuried,
                "In1.Cu",
                "In2.Cu",
            ),
            (
                Some("micro"),
                Some("F.Cu"),
                Some("In1.Cu"),
                VtMicro,
                "F.Cu",
                "In1.Cu",
            ),
            (
                Some("micro"),
                Some("B.Cu"),
                Some("F.Cu"),
                VtMicro,
                "F.Cu",
                "B.Cu",
            ),
        ];
        for (via_type, start, end, sent_type, front, back) in accepted {
            let mut item = via((146.0, 90.0), 0.3, 0.6, "NET_C");
            for (key, value) in [
                ("via_type", via_type),
                ("start_layer", start),
                ("end_layer", end),
            ] {
                if let Some(value) = value {
                    item[key] = json!(value);
                }
            }
            let args = json!({ "vias": [item] });
            let request =
                parse_request(&args).unwrap_or_else(|faults| panic!("{args}: {faults:?}"));
            let via = &request.vias[0];
            let (start, end) = via.span();
            assert_eq!(
                (via.via_type, layer_text(start), layer_text(end)),
                (sent_type, front, back),
                "{args}"
            );
        }
    }

    #[test]
    fn a_via_span_on_a_layer_the_board_lacks_is_refused() {
        let blind =
            parse_request(&json!({ "vias": [spanned("blind", Some("F.Cu"), Some("In1.Cu"))] }))
                .unwrap();
        let faults = resolve(&blind, &nets(), &enabled()).unwrap_err();
        assert_eq!(fields(&faults), ["vias[0].end_layer"]);
        assert!(
            faults[0].reason.contains("F.Cu, B.Cu"),
            "{}",
            faults[0].reason
        );
        assert!(resolve(&blind, &nets(), &four_layers()).is_ok());
        // The fault is under the key the request gave the layer.
        let reversed =
            parse_request(&json!({ "vias": [spanned("micro", Some("In1.Cu"), Some("F.Cu"))] }))
                .unwrap();
        assert_eq!(
            fields(&resolve(&reversed, &nets(), &enabled()).unwrap_err()),
            ["vias[0].start_layer"]
        );

        let buried =
            parse_request(&json!({ "vias": [spanned("buried", Some("In2.Cu"), Some("In3.Cu"))] }))
                .unwrap();
        let faults = resolve(&buried, &nets(), &four_layers()).unwrap_err();
        assert_eq!(fields(&faults), ["vias[0].end_layer"]);
        assert!(
            faults[0].reason.contains("F.Cu, In1.Cu, In2.Cu, B.Cu"),
            "{}",
            faults[0].reason
        );
    }

    /// Three points on one line, two of them the same, or a full circle's have
    /// no arc through them; the points are judged as they are sent, rounded to
    /// the nanometre.
    #[test]
    fn an_arc_needs_three_points_off_one_line() {
        let faults_of = |mid, end| {
            let args = json!({ "arcs": [arc((1.0, 2.0), mid, end, "F.Cu")] });
            parse_request(&args).err().unwrap_or_default()
        };
        assert_eq!(faults_of((2.0, 2.000001), (3.0, 2.0)), []);
        for (mid, end, field) in [
            ((2.0, 2.0), (3.0, 2.0), "arcs[0].mid"),
            ((2.0, 2.0000004), (3.0, 2.0), "arcs[0].mid"),
            ((1.0, 2.0), (3.0, 4.0), "arcs[0].mid"),
            ((3.0, 4.0), (3.0, 4.0), "arcs[0].mid"),
            ((2.0, 3.0), (1.0, 2.0), "arcs[0].end"),
        ] {
            assert_eq!(fields(&faults_of(mid, end)), [field], "{mid:?} {end:?}");
        }
    }

    /// The rest of an arc is checked as a track is, on its own and against the
    /// board.
    #[test]
    fn an_arcs_width_layer_and_net_are_checked_as_a_tracks_are() {
        let mut bad = arc((1.0, 2.0), (2.0, 3.0), (3.0, 2.0), "F.SilkS");
        bad["width"] = json!(0);
        bad["net"] = json!("");
        bad["mid"] = json!(7);
        let faults = parse_request(&json!({ "arcs": [bad] })).unwrap_err();
        assert_eq!(
            fields(&faults),
            [
                "arcs[0].width",
                "arcs[0].layer",
                "arcs[0].net",
                "arcs[0].mid"
            ]
        );
        let mut elsewhere = arc((1.0, 2.0), (2.0, 3.0), (3.0, 2.0), "In1.Cu");
        elsewhere["net"] = json!("NET_Z");
        let request = parse_request(&json!({ "arcs": [elsewhere] })).unwrap();
        let faults = resolve(&request, &nets(), &enabled()).unwrap_err();
        assert_eq!(fields(&faults), ["arcs[0].layer", "arcs[0].net"]);
    }

    /// An arc is sent as KiCad 10.0.8 itself holds the recorded one, but for
    /// the KIID, which KiCad gives.
    #[test]
    fn an_arc_is_sent_as_kicad_holds_its_own() {
        const ARCS: &[u8] =
            include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_layers_arcs.ipc.bin");
        let decoded = |item: &prost_types::Any| {
            kiapi::board::types::Arc::decode(item.value.as_slice()).unwrap()
        };
        let sent = decoded(&plan_of(&json!({ "arcs": [recorded_arc()] })).items()[0]);
        let recorded = kiapi::common::commands::GetItemsResponse::decode(ARCS).unwrap();
        let held = recorded
            .items
            .iter()
            .map(decoded)
            .find(|held| held.start == sent.start)
            .expect("KiCad holds an arc there");
        assert_eq!((sent.mid, sent.end), (held.mid, held.end));
        assert_eq!((sent.width, sent.layer), (held.width, held.layer));
        assert_eq!(sent.net.unwrap().name, held.net.unwrap().name);
    }

    /// What is sent for a blind via is what KiCad 10.0.8 itself holds for
    /// the two on the four-layer board: the type, the drill's ends, front
    /// first, and the one copper entry on F.Cu.
    #[test]
    fn a_blind_via_is_sent_as_kicad_holds_its_own() {
        let mut front = spanned("blind", Some("In1.Cu"), Some("F.Cu"));
        front["position"] = json!({ "x": 146.0, "y": 90.0 });
        let mut back = spanned("blind", Some("B.Cu"), Some("In2.Cu"));
        back["position"] = json!({ "x": 140.0, "y": 90.0 });
        let request = parse_request(&json!({ "vias": [front, back] })).unwrap();
        let plan = resolve(&request, &nets(), &four_layers()).unwrap();

        let answer = plan_json(&plan, "sha256:x", 50);
        assert_eq!(answer["vias"][0]["via_type"], "blind");
        assert_eq!(answer["vias"][0]["start_layer"], "F.Cu");
        assert_eq!(answer["vias"][0]["end_layer"], "In1.Cu");
        assert_eq!(answer["vias"][1]["start_layer"], "In2.Cu");
        assert_eq!(answer["vias"][1]["end_layer"], "B.Cu");

        let kicad = kiapi::common::commands::GetItemsResponse::decode(BLIND_VIAS).unwrap();
        let held: Vec<kiapi::board::types::Via> = kicad
            .items
            .iter()
            .map(|item| kiapi::board::types::Via::decode(item.value.as_slice()).unwrap())
            .collect();
        for item in plan.items() {
            let sent = kiapi::board::types::Via::decode(item.value.as_slice()).unwrap();
            let own = held
                .iter()
                .find(|via| via.position == sent.position)
                .expect("KiCad holds a via there");
            assert_eq!(sent.r#type, own.r#type);
            assert_eq!(sent.r#type, ViaType::VtBlind as i32);
            let (stack, kicad_stack) = (sent.pad_stack.unwrap(), own.pad_stack.clone().unwrap());
            assert_eq!(stack.r#type, kicad_stack.r#type);
            let (mut layers, mut kicad_layers) = (stack.layers.clone(), kicad_stack.layers.clone());
            layers.sort_unstable();
            kicad_layers.sort_unstable();
            assert_eq!(layers, kicad_layers);
            let (drill, kicad_drill) = (stack.drill.unwrap(), kicad_stack.drill.unwrap());
            assert_eq!(
                (
                    drill.start_layer,
                    drill.end_layer,
                    drill.diameter,
                    drill.shape
                ),
                (
                    kicad_drill.start_layer,
                    kicad_drill.end_layer,
                    kicad_drill.diameter,
                    kicad_drill.shape
                )
            );
            assert_eq!(stack.copper_layers.len(), 1);
            assert_eq!(kicad_stack.copper_layers.len(), 1);
            let (copper, kicad_copper) = (&stack.copper_layers[0], &kicad_stack.copper_layers[0]);
            assert_eq!(
                (copper.layer, copper.shape, copper.size),
                (kicad_copper.layer, kicad_copper.shape, kicad_copper.size)
            );
        }
    }

    /// The response names a created via's type and span from what KiCad
    /// reads back: the recorded through via, and the recorded blind ones.
    #[test]
    fn the_read_back_reports_kicads_via_type_and_span() {
        let report = |recorded: &[u8], kiid: &str| {
            kiapi::common::commands::GetItemsResponse::decode(recorded)
                .unwrap()
                .items
                .iter()
                .filter_map(stored_item)
                .find(|stored| stored.kiid == kiid)
                .unwrap()
                .report
        };
        for (recorded, kiid, via_type, start, end) in [
            (
                READ_BACK,
                "97fb9c73-15ec-4507-bd0d-27f94c7eb709",
                "through",
                "F.Cu",
                "B.Cu",
            ),
            (
                BLIND_VIAS,
                "ab6f8834-1aac-4fb7-b536-bb2b9e1d69cf",
                "blind",
                "F.Cu",
                "In1.Cu",
            ),
            (
                BLIND_VIAS,
                "17b4d6e4-982d-4d3d-aa69-1ad59d44a1c3",
                "blind",
                "In2.Cu",
                "B.Cu",
            ),
        ] {
            let report = report(recorded, kiid);
            assert_eq!(report["via_type"], via_type, "{report}");
            assert_eq!(report["start_layer"], start, "{report}");
            assert_eq!(report["end_layer"], end, "{report}");
        }
    }

    #[test]
    fn the_plan_revision_covers_each_vias_type_and_span() {
        let revision = |item: Value| {
            let args = json!({ "vias": [item] });
            revision_of(&args, &nets(), &four_layers())
        };
        let blind = revision(spanned("blind", Some("F.Cu"), Some("In1.Cu")));
        assert_eq!(
            blind,
            revision(spanned("blind", Some("In1.Cu"), Some("F.Cu")))
        );
        assert_ne!(
            blind,
            revision(spanned("micro", Some("F.Cu"), Some("In1.Cu")))
        );
        assert_ne!(
            blind,
            revision(spanned("blind", Some("F.Cu"), Some("In2.Cu")))
        );
        assert_ne!(
            blind,
            revision(spanned("buried", Some("In1.Cu"), Some("In2.Cu")))
        );
        assert_ne!(blind, revision(via((146.0, 90.0), 0.3, 0.6, "NET_C")));
    }

    #[test]
    fn a_net_or_layer_the_board_lacks_is_refused() {
        let request = parse_request(&json!({
            "tracks": [
                track((1.0, 2.0), (3.0, 2.0), 0.25, "F.Cu", "NET_Z"),
                track((1.0, 2.0), (3.0, 2.0), 0.25, "In1.Cu", "NET_D"),
            ],
            "vias": [via((1.0, 2.0), 0.3, 0.6, "net_d")]
        }))
        .unwrap();
        let faults = resolve(&request, &nets(), &enabled()).unwrap_err();
        assert_eq!(
            fields(&faults),
            ["tracks[0].net", "tracks[1].layer", "vias[0].net"]
        );
        assert!(
            faults[1].reason.contains("F.Cu, B.Cu"),
            "{}",
            faults[1].reason
        );
    }

    #[test]
    fn net_zero_is_never_a_target_whatever_it_is_called() {
        let mut table = nets();
        table.push(IpcNet {
            name: "GHOST".to_string(),
            netcode: 0,
        });
        let request =
            parse_request(&json!({ "vias": [via((1.0, 2.0), 0.3, 0.6, "GHOST")] })).unwrap();
        assert_eq!(
            fields(&resolve(&request, &table, &enabled()).unwrap_err()),
            ["vias[0].net"]
        );
    }

    #[test]
    fn the_plan_revision_is_stable_and_bound_to_the_plan_and_the_board() {
        let base = revision_of(&batch(), &nets(), &enabled());
        assert!(base.starts_with("sha256:"));
        assert_eq!(base, revision_of(&batch(), &nets(), &enabled()));
        let mut reordered = nets();
        reordered.reverse();
        assert_eq!(base, revision_of(&batch(), &reordered, &enabled()));

        // A net the plan does not use, renamed.
        let mut renamed = nets();
        renamed
            .iter_mut()
            .find(|net| net.name == "NET_B")
            .unwrap()
            .name = "NET_B2".into();
        assert_ne!(base, revision_of(&batch(), &renamed, &enabled()));
        let mut added = nets();
        added.push(IpcNet {
            name: "NET_E".into(),
            netcode: 5,
        });
        assert_ne!(base, revision_of(&batch(), &added, &enabled()));
        let mut renumbered = nets();
        renumbered
            .iter_mut()
            .find(|net| net.name == "NET_D")
            .unwrap()
            .netcode = 9;
        assert_ne!(base, revision_of(&batch(), &renumbered, &enabled()));

        let mut four_layers = enabled();
        four_layers.copper_layer_count = 4;
        for layer in [BoardLayer::BlIn1Cu, BoardLayer::BlIn2Cu] {
            four_layers.layers.push(IpcLayer {
                name: String::new(),
                id: layer as i32,
                kind: String::new(),
                display_name: None,
            });
        }
        assert_ne!(base, revision_of(&batch(), &nets(), &four_layers));
        // As many layers, one of them another.
        let mut swapped = enabled();
        swapped
            .layers
            .iter_mut()
            .find(|layer| layer.id == BoardLayer::BlUser4 as i32)
            .unwrap()
            .id = BoardLayer::BlUser5 as i32;
        assert_ne!(base, revision_of(&batch(), &nets(), &swapped));

        let mut moved = batch();
        moved["tracks"][1]["end"]["x"] = json!(99.175001);
        assert_ne!(base, revision_of(&moved, &nets(), &enabled()));
        let mut wider = batch();
        wider["tracks"][0]["width"] = json!(0.3);
        assert_ne!(base, revision_of(&wider, &nets(), &enabled()));
        let mut renetted = batch();
        renetted["vias"][1]["net"] = json!("NET_A");
        assert_ne!(base, revision_of(&renetted, &nets(), &enabled()));
        let mut larger = batch();
        larger["vias"][0]["size"] = json!(0.8);
        assert_ne!(base, revision_of(&larger, &nets(), &enabled()));
        let mut bent = batch();
        bent["arcs"] = json!([recorded_arc()]);
        let with_arc = revision_of(&bent, &nets(), &enabled());
        assert_ne!(base, with_arc);
        bent["arcs"][0]["mid"]["y"] = json!(90.000001);
        assert_ne!(with_arc, revision_of(&bent, &nets(), &enabled()));

        let plan = plan_of(&batch());
        assert_ne!(
            base,
            plan_revision(
                &document("/boards/other.kicad_pcb"),
                &nets(),
                &enabled(),
                &plan
            )
        );

        // The plan's file, by its path and its bytes.
        let in_file = |path: &str, byte: u8| {
            let mut plan = plan.clone();
            plan.file = Some(PlanFile {
                path: path.into(),
                digest: [byte; 32],
            });
            plan_revision(
                &document("/boards/issue96.kicad_pcb"),
                &nets(),
                &enabled(),
                &plan,
            )
        };
        let revisions: HashSet<String> = [
            base,
            in_file("/boards/a.json", 1),
            in_file("/boards/a.json", 2),
            in_file("/boards/b.json", 1),
        ]
        .into();
        assert_eq!(revisions.len(), 4);
    }

    /// The descriptions are as kicad-cli 10.0.9 writes them, for nets whose files spell them
    /// `/sub/D[0]`, `/a{slash}b` and `~{RST}`.
    #[test]
    fn a_description_names_its_net_brackets_and_escapes_included() {
        let nets = ["0", "/sub/D[0]", "/a{slash}b", "~{RST}"].map(unescape);
        let nets = BTreeSet::from(nets);
        for (description, net) in [
            ("Pad 1 [/sub/D[0]] of N1 on F.Cu", Some("/sub/D[0]")),
            ("Pad 1 [/a/b] of S1 on F.Cu", Some("/a/b")),
            ("Pad 1 [~{RST}] of Q1 on F.Cu", Some("~{RST}")),
            ("Track [OTHER] on F.Cu, length 8.0000 mm", None),
            ("Zone 'fill [0]' [~{RST}] on F.Cu, priority 0", None),
        ] {
            assert_eq!(described_net(description, &nets), net, "{description}");
        }
    }

    /// What `open_nets` says of a plan of one via on `/a{slash}b`, given a
    /// report whose one missing connection is between `items`.
    fn open_nets_between(items: [&str; 2]) -> OpenNets {
        open_nets_beside("NET_C", items)
    }

    /// [`open_nets_between`], with the board's `NET_C` named `other`.
    fn open_nets_beside(other: &str, items: [&str; 2]) -> OpenNets {
        let request = json!({
            "board": "/b.kicad_pcb",
            "vias": [{
                "position": { "x": 150, "y": 150 }, "size": 0.6, "drill": 0.3, "net": "/a{slash}b"
            }]
        });
        let nets = [IpcNet {
            name: "/a{slash}b".to_string(),
            netcode: 4,
        }];
        let plan = resolve(&parse_request(&request).unwrap(), &nets, &enabled()).unwrap();
        let report = serde_json::from_value(json!({
            "violations": [],
            "unconnected_items": [{
                "severity": "error",
                "description": "Missing connection between items",
                "rule": "unconnected_items",
                "items": items.map(|description| json!({ "description": description })),
            }],
            "ignored_checks": [],
        }))
        .unwrap();
        let board = include_str!("../../../copperpour-core/tests/fixtures/issue_96.kicad_pcb")
            .replace("NET_D", "/a{slash}b")
            .replace("NET_C", other);
        open_nets(missing_connections(&report, &board), &plan)
    }

    /// What `nets_opened` says of a plan of one via on SIG, given two reports
    /// of KiCad on `zone_stitching_kicad10.kicad_pcb`, whose nets are GND and SIG.
    fn opened_between(before: &str, after: &str) -> (Vec<Value>, Option<String>) {
        let board = include_str!(
            "../../../copperpour-core/tests/fixtures/zone_stitching_kicad10.kicad_pcb"
        );
        let nets = [("GND", 1), ("SIG", 2)].map(|(name, netcode)| IpcNet {
            name: name.to_string(),
            netcode,
        });
        let request = json!({ "vias": [{
            "position": { "x": 108, "y": 58 }, "size": 0.6, "drill": 0.3, "net": "SIG"
        }] });
        let plan = resolve(&parse_request(&request).unwrap(), &nets, &enabled()).unwrap();
        // What KiCad calls a finding's `type` is read as its `rule`.
        let missing = |report: &str| {
            let report = report.replace("\"type\":", "\"rule\":");
            missing_connections(&serde_json::from_str(&report).unwrap(), board)
        };
        nets_opened(&missing(before), &missing(after), &plan, &nets)
    }

    const POUR_WHOLE_DRC: &str =
        include_str!("../../../copperpour-core/tests/fixtures/zone_stitching_kicad10.drc.json");
    const POUR_CUT_DRC: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/zone_stitching_ring_kicad10.drc.json"
    );

    /// KiCad's own reports of a board before and after a ring of SIG tracks cuts
    /// its GND pour. SIG gains a gap too, but is the plan's own net, which
    /// `open_nets` has.
    #[test]
    fn a_ring_that_cuts_a_pour_opens_the_pours_net() {
        let cut = json!({
            "net": "GND", "unconnected_count_before": 2, "unconnected_count_after": 3
        });
        assert_eq!(
            opened_between(POUR_WHOLE_DRC, POUR_CUT_DRC),
            (vec![cut], None)
        );
        assert_eq!(opened_between(POUR_CUT_DRC, POUR_WHOLE_DRC), (vec![], None));
    }

    /// KiCad stops at 499 missing connections. A gap may then be old and not
    /// listed for the board as it is, so no net is named; where only the copy's
    /// list stops, what it gained is certain, and another net can be missing.
    #[test]
    fn nets_opened_is_not_complete_when_kicad_stopped_at_its_limit() {
        let at_limit = |report: &str| {
            let mut report: Value = serde_json::from_str(report).unwrap();
            let missing = report["unconnected_items"].as_array_mut().unwrap();
            let gnd = missing
                .iter()
                .find(|gap| gap.to_string().contains("[GND]"))
                .unwrap()
                .clone();
            missing.resize(499, gnd);
            report.to_string()
        };
        let (opened, unknown) = opened_between(&at_limit(POUR_WHOLE_DRC), POUR_CUT_DRC);
        assert!(opened.is_empty(), "{opened:?}");
        let unknown = unknown.unwrap();
        assert!(
            unknown.starts_with("for the board as it is, KiCad stopped"),
            "{unknown}"
        );

        let (opened, unknown) = opened_between(POUR_WHOLE_DRC, &at_limit(POUR_CUT_DRC));
        assert_eq!(opened.len(), 1, "{opened:?}");
        assert_eq!(opened[0]["net"], "GND");
        let unknown = unknown.unwrap();
        assert!(unknown.starts_with("KiCad stopped"), "{unknown}");
    }

    /// A net is named as the board names it, not as KiCad shows it, the largest
    /// gain first. One of two nets KiCad shows alike is not named, and can be
    /// missing when the plan is on the other, though their count is as it was.
    #[test]
    fn an_opened_net_has_the_boards_name_for_it() {
        let nets = ["/a{slash}b", "B", "C", "D", "/x/y", "/x{slash}y"].map(|name| IpcNet {
            name: name.to_string(),
            netcode: 1,
        });
        let open = |counts: &[(&str, usize)]| OpenNets {
            counts: counts
                .iter()
                .map(|(net, n)| (net.to_string(), *n))
                .collect(),
            shared: BTreeSet::from(["/x/y".to_string()]),
            incomplete: None,
        };
        let plan_on = |net: &str| {
            let request = json!({ "vias": [{
                "position": { "x": 1, "y": 1 }, "size": 0.6, "drill": 0.3, "net": net
            }] });
            resolve(&parse_request(&request).unwrap(), &nets, &enabled()).unwrap()
        };
        let (opened, unknown) = nets_opened(
            &open(&[("D", 1)]),
            &open(&[("/a/b", 1), ("/x/y", 1), ("B", 3), ("C", 1), ("D", 1)]),
            &plan_on("C"),
            &nets,
        );
        let named: Vec<&Value> = opened.iter().map(|row| &row["net"]).collect();
        assert_eq!(named, ["B", "/a{slash}b"]);
        let alike = "two nets of the board as '/x/y'";
        assert!(unknown.unwrap().contains(alike));

        let same = open(&[("/x/y", 1)]);
        let (opened, unknown) = nets_opened(&same, &same, &plan_on("/x{slash}y"), &nets);
        assert!(opened.is_empty(), "{opened:?}");
        assert!(unknown.unwrap().contains(alike));
    }

    /// A net the plan has only a via on is found, though KiCad's report spells
    /// it `/a/b`. The descriptions are kicad-cli 10.0.9's.
    #[test]
    fn a_via_only_net_is_found_as_kicad_spells_it() {
        let open = open_nets_between(["Pad 2 [/a/b] of R2 on F.Cu", "Via [/a/b] on F.Cu - B.Cu"]);
        assert_eq!(open.counts, BTreeMap::from([("/a{slash}b".to_string(), 1)]));
        assert_eq!(open.incomplete, None);
    }

    /// KiCad shows `/a{slash}b` and `/a/b` alike, so a gap on either is not
    /// counted on the plan's net, and leaves the list incomplete.
    #[test]
    fn a_gap_on_one_of_two_nets_shown_alike_is_not_counted() {
        let items = ["Pad 1 [/a/b] of R3 on F.Cu", "Pad 2 [/a/b] of R4 on F.Cu"];
        let open = open_nets_beside("/a/b", items);
        assert!(open.counts.is_empty(), "{open:?}");
        let reason = open.incomplete.unwrap();
        assert!(
            reason.contains("two nets of the board as '/a/b'"),
            "{reason}"
        );

        // With no gap on either, both are finished.
        let items = ["Pad 1 [NET_A] of R1 on F.Cu", "Pad 1 [NET_A] of R2 on F.Cu"];
        let open = open_nets_beside("/a/b", items);
        assert_eq!((open.counts.len(), open.incomplete), (0, None));
    }

    /// A connection whose items name two nets is counted on neither, and
    /// leaves the list incomplete.
    #[test]
    fn a_connection_that_names_two_nets_is_not_read() {
        let open = open_nets_between([
            "Track [NET_C] on F.Cu, length 4.1750 mm",
            "Via [/a/b] on F.Cu - B.Cu",
        ]);
        assert!(open.counts.is_empty(), "{open:?}");
        assert!(open.incomplete.is_some());
    }

    /// Each planned item is a line before the board's closing parenthesis,
    /// with the UUID that names its label: a track and each type of via as
    /// KiCad 10.0.8 writes them back when it resaves that copy
    /// (`tests/fixtures/issue_96_layers_planned.README.md`).
    #[test]
    fn the_copy_holds_each_planned_item_as_kicad_writes_it() {
        let mut blind = spanned("blind", Some("F.Cu"), Some("In1.Cu"));
        blind["position"] = json!({ "x": 150, "y": 100 });
        let mut buried = spanned("buried", Some("In1.Cu"), Some("In2.Cu"));
        buried["position"] = json!({ "x": 152, "y": 100 });
        let mut micro = spanned("micro", Some("F.Cu"), Some("In1.Cu"));
        micro["position"] = json!({ "x": 154, "y": 100 });
        let request = json!({
            "tracks": [track((150.0, 100.0), (154.0, 100.0), 0.2, "In1.Cu", "NET_C")],
            "vias": [blind, buried, micro, via((156.0, 100.0), 0.3, 0.6, "NET_C")],
        });
        let plan = resolve(&parse_request(&request).unwrap(), &nets(), &four_layers()).unwrap();
        let board =
            include_str!("../../../copperpour-core/tests/fixtures/issue_96_layers.kicad_pcb");
        let (text, planned) = candidate_text(board, &plan).unwrap();
        let added = text
            .strip_prefix(board.trim_end().strip_suffix(')').unwrap())
            .unwrap();
        assert_eq!(added.lines().count(), 6, "{added}");
        assert!(added.ends_with("\n)\n"), "{added}");
        let copper = |text: &str| {
            let board = copperpour_sexp::parse_sexp(text).unwrap();
            let mut copper: Vec<copperpour_sexp::SexpNode> = board
                .children()
                .unwrap()
                .iter()
                .filter(|node| matches!(node.head(), Some("segment" | "via")))
                .cloned()
                .collect();
            copper.sort_by(|a, b| a.find_str("uuid").cmp(&b.find_str("uuid")));
            copper
        };
        assert_eq!(
            copper(&text),
            copper(include_str!(
                "../../../copperpour-core/tests/fixtures/issue_96_layers_planned.kicad_pcb"
            ))
        );
        let labels: HashMap<&str, &str> = planned
            .iter()
            .map(|(uuid, label)| (uuid.as_str(), label.as_str()))
            .collect();
        assert_eq!(
            labels,
            HashMap::from([
                ("36b76730-474e-4198-9483-a6788d4f70d6", "tracks[0]"),
                ("5e68e5e0-e359-4632-9ea3-ccb333dc1a9e", "vias[0]"),
                ("9befa5de-488f-43d6-a052-a4bf6bb20a5d", "vias[1]"),
                ("46fadbc1-0997-4fe3-9868-dfc102edc76c", "vias[2]"),
                ("ce6d7a9f-bc07-470e-9237-df032f4a549d", "vias[3]"),
            ])
        );
        assert!(candidate_text("(kicad_pcb", &plan).is_none());
    }

    /// The recorded arc, planned again on the board that holds it, is the node
    /// KiCad wrote for it, but for the UUID.
    #[test]
    fn the_copy_holds_an_arc_as_kicad_writes_it() {
        const HELD: &str = "37d64abc-9509-4951-b192-03a717da9b67";
        let plan = plan_of(&json!({ "arcs": [recorded_arc()] }));
        let board =
            include_str!("../../../copperpour-core/tests/fixtures/issue_96_layers.kicad_pcb");
        let (text, planned) = candidate_text(board, &plan).unwrap();
        let (uuid, label) = planned.iter().next().unwrap();
        assert_eq!(label, "arcs[0]");
        let copy = copperpour_sexp::parse_sexp(&text.replace(uuid.as_str(), HELD)).unwrap();
        let arcs: Vec<_> = copy
            .children()
            .unwrap()
            .iter()
            .filter(|node| node.head() == Some("arc"))
            .filter(|node| node.find_str("uuid") == Some(HELD))
            .collect();
        assert_eq!(arcs.len(), 2, "{text}");
        assert_eq!(arcs[0], arcs[1]);
    }

    #[test]
    fn a_uuid_to_remove_is_given_once_and_not_empty() {
        let request = parse_request(&json!({ "remove": ["AB-1", "ab-2"] })).unwrap();
        let uuids = ["ab-1", "ab-2"].map(|id| Removal::Uuid(id.to_string()));
        assert_eq!(request.remove, uuids, "as KiCad writes them");
        let faults =
            parse_request(&json!({ "remove": ["ab-1", "", "AB-1", 4, "ab-2"] })).unwrap_err();
        assert_eq!(fields(&faults), ["remove[1]", "remove[2]", "remove[3]"]);
        assert_eq!(faults[1].reason, "repeats ab-1");
        let nowhere = json!({ "remove": [{ "position": { "x": 1, "y": 1 } }] });
        let faults = parse_request(&nowhere).unwrap_err();
        assert_eq!(fields(&faults), ["remove[0].net"], "a place names its net");
    }

    /// The copy leaves out an item to remove, and needs KiCad's text to hold
    /// each of them.
    #[test]
    fn the_copy_leaves_out_what_is_removed() {
        const HELD: &str = "37d64abc-9509-4951-b192-03a717da9b67";
        let board =
            include_str!("../../../copperpour-core/tests/fixtures/issue_96_layers.kicad_pcb");
        let without = without_items(board, vec![HELD.to_string()]).unwrap();
        assert!(board.contains(HELD) && !without.contains(HELD));
        assert!(without_items(&without, vec![HELD.to_string()]).is_none());
    }
}

/// `apply_copper` through served `tools/call`, against a KiCad double that
/// replays KiCad 10.0.8's recorded answers for the batch in
/// `tests/fixtures/issue_95_ipc.README.md`: its net table and layers, its
/// `CreateItems` answer, its read-back after the commit (T2 on `NET_C`, V2 on
/// `NET_A`) and its `DeleteItems` answer, each cut down to the items asked for.
#[cfg(test)]
mod served_tests {
    use crate::mcp::handler::McpHandler;
    use crate::test_support::MockIpcServer;
    use crate::tools::pcb_board::board_mock::board_document;
    use crate::tools::pcb_routing_items::Item;
    use copperpour_ipc::builders::{any_is, any_type_name, pack_any};
    use copperpour_ipc::client::GET_ITEMS_BY_ID_NONE_FOUND;
    use copperpour_ipc::proto::kiapi;
    use copperpour_sexp::paths::display_path;
    use kiapi::common::commands as command;
    use kiapi::common::{ApiRequest, ApiResponse, ApiResponseStatus, ApiStatusCode};
    use prost::Message;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};

    const NETS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_95_nets.ipc.bin");
    const ENABLED_LAYERS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_95_enabled_layers.ipc.bin");
    const CREATED: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_95_create_response.ipc.bin");
    const READ_BACK: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_95_readback.ipc.bin");
    const DELETED: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_95_delete_response.ipc.bin");

    // The copper check's reads, from the #96 capture of the same board with
    // its 3 tracks and 2 vias (`issue_96_ipc.README.md`).
    const FOOTPRINTS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_footprints.ipc.bin");
    const TRACKS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_tracks.ipc.bin");
    const VIAS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_vias.ipc.bin");
    const ARCS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_arcs.ipc.bin");
    const PRESENCE: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_presence.ipc.bin");
    /// The four-layer board's arcs (`issue_96_layers_ipc.README.md`): how
    /// KiCad holds [`A1`] once it is created.
    const HELD_ARCS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_layers_arcs.ipc.bin");
    const OUTLINES: [(kiapi::board::types::BoardLayer, &[u8]); 2] = [
        (
            kiapi::board::types::BoardLayer::BlFCu,
            include_bytes!(
                "../../../copperpour-core/tests/fixtures/issue_96_polygons_before_F_Cu.ipc.bin"
            ),
        ),
        (
            kiapi::board::types::BoardLayer::BlBCu,
            include_bytes!(
                "../../../copperpour-core/tests/fixtures/issue_96_polygons_before_B_Cu.ipc.bin"
            ),
        ),
    ];
    /// F.Cu's outlines with R1 moved to (120.825, 100).
    const STALE_F_CU_OUTLINES: &[u8] = include_bytes!(
        "../../../copperpour-core/tests/fixtures/issue_96_polygons_case2_F_Cu.ipc.bin"
    );
    /// KiCad's text of the board, as its file holds it.
    const BOARD_TEXT: &str =
        include_str!("../../../copperpour-core/tests/fixtures/issue_96.kicad_pcb");
    /// kicad-cli 10.0.8's DRC of the board's copy with the full batch added
    /// (`issue_96_planned.README.md`).
    #[cfg(unix)]
    const PLANNED_DRC: &str =
        include_str!("../../../copperpour-core/tests/fixtures/issue_96_planned.drc.json");
    /// kicad-cli 10.0.9's DRC of the same copy, in a project that ignores
    /// `unconnected_items` (`issue_96_planned.README.md`).
    #[cfg(unix)]
    const UNCONNECTED_IGNORED_DRC: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/issue_96_planned_unconnected_ignored.drc.json"
    );

    /// kicad-cli 10.0.9's DRC of the board's copy with `moved_batch` added, in
    /// a project that excludes both missing connections
    /// (`issue_96_planned.README.md`).
    #[cfg(unix)]
    const MOVED_EXCLUDED_DRC: &str =
        include_str!("../../../copperpour-core/tests/fixtures/issue_96_moved_excluded.drc.json");

    // The board's NET_C copper, as KiCad names it: the track from R2 pad 1,
    // where T2 ends, and the via at (120, 100) with no track.
    const R2_TRACK: &str = "0335fe60-230b-4695-95ac-698836799eeb";
    const LONE_VIA: &str = "424e71ba-90b9-4287-835a-410e3510db12";

    /// The board's NET_C track (125, 100)-(128, 100) on F.Cu.
    const LONE_TRACK: &str = "3236141c-2c15-4b0f-9c9f-b39f826067c1";

    // The KIIDs KiCad gave the recorded batch.
    const T1: &str = "a9120183-d94c-4e22-98e1-75ae01dacf05";
    const V1: &str = "97fb9c73-15ec-4507-bd0d-27f94c7eb709";
    const T2: &str = "e0932d42-fcee-4f81-893e-ef4682d0809b";
    const V2: &str = "e13233db-0e62-41e4-848f-0368fd3948ee";
    /// The KIID KiCad recorded for the arc [`a1`] asks for.
    const A1: &str = "37d64abc-9509-4951-b192-03a717da9b67";

    /// Departures from the recorded KiCad, one per failure path.
    #[derive(Clone, Copy, Default)]
    struct Quirks {
        /// `CreateItems` refuses the first via (`ISC_INVALID_DATA`, no item).
        refuse_first_via: bool,
        /// `CreateItems` reports the first item created but sends no item back.
        first_item_without_kiid: bool,
        /// `CreateItems` answers one result fewer than it was sent items.
        one_result_short: bool,
        /// Dropping a commit leaves its changes on the board.
        drop_keeps_items: bool,
        /// `EndCommit` refuses to drop, so the commit stays open.
        drop_refused: bool,
        /// `DeleteItems` answers as recorded but removes nothing.
        delete_keeps_items: bool,
        /// `GetItemsById` answers this refusal once something was deleted.
        lookup_after_delete: Option<(ApiStatusCode, &'static str)>,
        /// `GetItemsById` never lists this KIID.
        omit_from_read_back: Option<&'static str>,
        /// `GetItemsById` reads every item back on the net it was requested
        /// on.
        read_back_as_requested: bool,
        /// `DeleteItems` refuses every item (`IDS_IMMUTABLE`).
        delete_refused: bool,
        /// `CreateItems` refuses a removed item that is put back
        /// (`ISC_INVALID_DATA`).
        refuse_put_back: bool,
        /// `CreateItems` answers an item put back as created, but the board
        /// never holds it.
        lose_put_back: bool,
        /// The board holds a track put back locked, which the report of it
        /// does not say.
        change_put_back: bool,
        /// The board's text gives [`LONE_TRACK`] a solder-mask opening, which
        /// its message does not carry, until the track is put back.
        put_back_loses_mask: bool,
        /// `BeginCommit` answers with no payload.
        lose_begin_reply: bool,
        /// `GetItemsById` answers without a status once a commit has opened.
        lose_lookup_in_commit: bool,
        /// `CreateItems` answers with no payload.
        lose_create_reply: bool,
        /// `EndCommit` publishes the commit and answers with no payload.
        lose_publish_reply: bool,
    }

    #[cfg(unix)]
    mod routed_board_import;
    mod routing_copy;

    #[derive(Default)]
    struct Board {
        /// Every command received, `EndCommit` with its action.
        sent: Vec<String>,
        staged: Vec<String>,
        on_board: BTreeSet<String>,
        /// The board's own tracks, arcs and vias.
        own: Vec<prost_types::Any>,
        /// Removed items put back, staged in the commit.
        staged_own: Vec<prost_types::Any>,
        /// KIIDs staged for deletion in the commit.
        staged_deletions: Vec<String>,
        created: Vec<command::CreateItems>,
        deleted: Vec<Vec<String>>,
        /// What KiCad now calls NET_B.
        net_b_name: Option<&'static str>,
        /// A different board opened on the same socket.
        open_path: Option<String>,
        /// `GetPadShapeAsPolygon` is refused, so the copper check cannot
        /// complete.
        refuse_pad_shapes: bool,
        /// `GetItems` answers `AS_BUSY`.
        busy_item_reads: bool,
        /// `GetOpenDocuments` answers this status, naming no board.
        no_documents: Option<ApiStatusCode>,
        /// `GetPadShapeAsPolygon` answers F.Cu with the outlines KiCad gave
        /// with R1 moved to (120.825, 100), where the footprints have it at
        /// (110, 95): a stale answer.
        stale_outlines: bool,
        /// `CheckPadstackPresenceOnLayers` answers the NET_C via at
        /// (120, 100) `PspNotPresent` on B.Cu.
        lone_via_off_b_cu: bool,
        /// It is KiCad 11, not 10.
        kicad_11: bool,
        /// KiCad's text of the board, when not `BOARD_TEXT`.
        text: Option<String>,
        /// What that text becomes when a commit goes through.
        text_after_commit: Option<String>,
        /// What the board's own items are once a commit opens: another call's
        /// commit came first.
        own_at_begin: Option<Vec<prost_types::Any>>,
        /// The clearance KiCad gives each net, when not 0.2 mm.
        clearance_mm: Option<f64>,
    }

    impl Board {
        fn nets(&self) -> kiapi::board::commands::NetsResponse {
            let mut nets = kiapi::board::commands::NetsResponse::decode(NETS).unwrap();
            for net in &mut nets.nets {
                if net.name == "NET_B" {
                    net.name = self.net_b_name.unwrap_or("NET_B").to_string();
                }
            }
            nets
        }
    }

    fn reply(code: ApiStatusCode, error: &str, message: Option<prost_types::Any>) -> ApiResponse {
        ApiResponse {
            status: Some(ApiResponseStatus {
                status: code as i32,
                error_message: error.to_string(),
            }),
            header: None,
            message,
        }
    }

    fn ok(message: prost_types::Any) -> ApiResponse {
        reply(ApiStatusCode::AsOk, "", Some(message))
    }

    fn recorded(type_name: &str, bytes: &[u8]) -> prost_types::Any {
        prost_types::Any {
            type_url: format!("type.googleapis.com/{type_name}"),
            value: bytes.to_vec(),
        }
    }

    fn routed(item: &prost_types::Any) -> Item {
        let item = crate::tools::pcb_board::board_mock::not_post_machined(item);
        Item::decode(&item).unwrap().expect("a track, arc or via")
    }

    /// A track's ends, an arc's three points or a via's position, in nm: how
    /// the double matches a requested item to the one KiCad created for it.
    fn place(item: &prost_types::Any) -> Option<Vec<i64>> {
        let points = match routed(item) {
            Item::Track(track) => vec![track.start?, track.end?],
            Item::Arc(arc) => vec![arc.start?, arc.mid?, arc.end?],
            Item::Via(via) => vec![via.position?],
        };
        Some(points.iter().flat_map(|at| [at.x_nm, at.y_nm]).collect())
    }

    fn kiid(item: &prost_types::Any) -> String {
        routed(item).id().unwrap().to_string()
    }

    fn held_arcs() -> Vec<prost_types::Any> {
        command::GetItemsResponse::decode(HELD_ARCS).unwrap().items
    }

    /// The document a board command names, for the commands that name one.
    fn named_document(
        name: &str,
        command: &prost_types::Any,
    ) -> Option<Option<kiapi::common::types::DocumentSpecifier>> {
        let bytes = command.value.as_slice();
        Some(match name {
            "GetNets" => {
                kiapi::board::commands::GetNets::decode(bytes)
                    .unwrap()
                    .board
            }
            "GetBoardEnabledLayers" => {
                kiapi::board::commands::GetBoardEnabledLayers::decode(bytes)
                    .unwrap()
                    .board
            }
            "SaveDocumentToString" => {
                command::SaveDocumentToString::decode(bytes)
                    .unwrap()
                    .document
            }
            "CreateItems" => command::CreateItems::decode(bytes)
                .unwrap()
                .header
                .and_then(|header| header.document),
            "GetItemsById" => command::GetItemsById::decode(bytes)
                .unwrap()
                .header
                .and_then(|header| header.document),
            "DeleteItems" => command::DeleteItems::decode(bytes)
                .unwrap()
                .header
                .and_then(|header| header.document),
            "GetItems" => command::GetItems::decode(bytes)
                .unwrap()
                .header
                .and_then(|header| header.document),
            "GetBoundingBox" => command::GetBoundingBox::decode(bytes)
                .unwrap()
                .header
                .and_then(|header| header.document),
            "CheckPadstackPresenceOnLayers" => {
                kiapi::board::commands::CheckPadstackPresenceOnLayers::decode(bytes)
                    .unwrap()
                    .board
            }
            "GetPadShapeAsPolygon" => {
                kiapi::board::commands::GetPadShapeAsPolygon::decode(bytes)
                    .unwrap()
                    .board
            }
            _ => return None,
        })
    }

    /// Every pad of the recorded footprints: its footprint's KIID and
    /// reference, its number and its KIID.
    fn recorded_pads() -> Vec<(String, String, String, String)> {
        let footprints = command::GetItemsResponse::decode(FOOTPRINTS).unwrap();
        let mut pads = Vec::new();
        for item in &footprints.items {
            let footprint =
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap();
            let reference = footprint
                .reference_field
                .and_then(|field| field.text)
                .and_then(|text| text.text)
                .map(|text| text.text)
                .unwrap();
            for pad in &footprint.definition.as_ref().unwrap().items {
                if any_is(pad, "kiapi.board.types.Pad") {
                    let pad = kiapi::board::types::Pad::decode(pad.value.as_slice()).unwrap();
                    pads.push((
                        footprint.id.clone().unwrap().value,
                        reference.clone(),
                        pad.number,
                        pad.id.unwrap().value,
                    ));
                }
            }
        }
        pads
    }

    /// The KIID KiCad recorded for pad `number` of `reference`.
    fn pad_kiid(reference: &str, number: &str) -> String {
        recorded_pads()
            .into_iter()
            .find(|(_, held, pad, _)| held == reference && pad == number)
            .map(|(_, _, _, kiid)| kiid)
            .unwrap()
    }

    /// A box for the footprint with KIID `id`, `(x, y, width, height)` in mm:
    /// around its pads' recorded outlines, which KiCad's own box holds.
    fn footprint_box(id: &str) -> (f64, f64, f64, f64) {
        use kiapi::common::types::poly_line_node::Geometry;
        let pads: Vec<String> = recorded_pads()
            .into_iter()
            .filter(|(footprint, ..)| footprint == id)
            .map(|(.., kiid)| kiid)
            .collect();
        let (mut low, mut high) = ((i64::MAX, i64::MAX), (i64::MIN, i64::MIN));
        for (_, bytes) in OUTLINES {
            let outlines =
                kiapi::board::commands::PadShapeAsPolygonResponse::decode(bytes).unwrap();
            for (pad, polygon) in outlines.pads.iter().zip(&outlines.polygons) {
                if !pads.contains(&pad.value) {
                    continue;
                }
                for node in &polygon.outline.as_ref().unwrap().nodes {
                    let Some(Geometry::Point(point)) = node.geometry else {
                        panic!("a recorded outline node that is not a point")
                    };
                    low = (low.0.min(point.x_nm), low.1.min(point.y_nm));
                    high = (high.0.max(point.x_nm), high.1.max(point.y_nm));
                }
            }
        }
        let mm = copperpour_ipc::builders::nm_to_mm;
        (mm(low.0), mm(low.1), mm(high.0 - low.0), mm(high.1 - low.1))
    }

    /// KiCad's recorded answer to one of the copper check's reads, cut down
    /// to the items and layers asked for, as KiCad answers, and changed as
    /// `board`'s flags say.
    fn copper_check_read(
        name: &str,
        command: &prost_types::Any,
        board: &Board,
    ) -> Option<prost_types::Any> {
        use kiapi::board::commands as board_commands;
        use kiapi::common::types::KiCadObjectType as Kot;
        let bytes = command.value.as_slice();
        Some(match name {
            "GetItems" => {
                let asked = command::GetItems::decode(bytes).unwrap();
                let recorded_items = match asked.types.as_slice() {
                    [kind] if *kind == Kot::KotPcbFootprint as i32 => FOOTPRINTS,
                    // Tracks, arcs and vias at once, as `create_copper_in`
                    // asks: the board's own and the created ones.
                    [_, _, _] => {
                        let mut answer = command::GetItemsResponse::decode(READ_BACK).unwrap();
                        answer.items.extend(held_arcs());
                        answer
                            .items
                            .retain(|item| board.on_board.contains(&kiid(item)));
                        answer.items.extend(board.own.iter().cloned());
                        return Some(pack_any(&answer, "kiapi.common.commands.GetItemsResponse"));
                    }
                    // The board's own tracks, arcs and vias, as a test left
                    // them.
                    [kind]
                        if [Kot::KotPcbTrace, Kot::KotPcbArc, Kot::KotPcbVia]
                            .iter()
                            .any(|own| *own as i32 == *kind) =>
                    {
                        let (recorded_items, type_name) = if *kind == Kot::KotPcbTrace as i32 {
                            (TRACKS, "kiapi.board.types.Track")
                        } else if *kind == Kot::KotPcbArc as i32 {
                            (ARCS, "kiapi.board.types.Arc")
                        } else {
                            (VIAS, "kiapi.board.types.Via")
                        };
                        let mut answer = command::GetItemsResponse::decode(recorded_items).unwrap();
                        answer.items = board
                            .own
                            .iter()
                            .filter(|item| any_is(item, type_name))
                            .cloned()
                            .collect();
                        return Some(pack_any(&answer, "kiapi.common.commands.GetItemsResponse"));
                    }
                    _ => return None,
                };
                recorded("kiapi.common.commands.GetItemsResponse", recorded_items)
            }
            "GetBoundingBox" => {
                crate::tools::pcb_board::board_mock::kicad_bounding_boxes(command, footprint_box)
            }
            "CheckPadstackPresenceOnLayers" => {
                let asked = board_commands::CheckPadstackPresenceOnLayers::decode(bytes).unwrap();
                let mut answer =
                    board_commands::PadstackPresenceResponse::decode(PRESENCE).unwrap();
                answer.entries.retain(|entry| {
                    asked.items.contains(entry.item.as_ref().unwrap())
                        && asked.layers.contains(&entry.layer)
                });
                if board.lone_via_off_b_cu {
                    for entry in &mut answer.entries {
                        if entry.item.as_ref().unwrap().value == LONE_VIA
                            && entry.layer == kiapi::board::types::BoardLayer::BlBCu as i32
                        {
                            entry.presence = board_commands::PadstackPresence::PspNotPresent as i32;
                        }
                    }
                }
                pack_any(&answer, "kiapi.board.commands.PadstackPresenceResponse")
            }
            "GetPadShapeAsPolygon" => {
                let asked = board_commands::GetPadShapeAsPolygon::decode(bytes).unwrap();
                let (layer, recorded_outlines) = OUTLINES
                    .into_iter()
                    .find(|(layer, _)| *layer as i32 == asked.layer)?;
                let recorded_outlines =
                    if board.stale_outlines && layer == kiapi::board::types::BoardLayer::BlFCu {
                        STALE_F_CU_OUTLINES
                    } else {
                        recorded_outlines
                    };
                let all =
                    board_commands::PadShapeAsPolygonResponse::decode(recorded_outlines).unwrap();
                let mut answer = board_commands::PadShapeAsPolygonResponse::default();
                for pad in &asked.pads {
                    let index = all.pads.iter().position(|id| id == pad)?;
                    answer.pads.push(all.pads[index].clone());
                    answer.polygons.push(all.polygons[index].clone());
                }
                pack_any(&answer, "kiapi.board.commands.PadShapeAsPolygonResponse")
            }
            _ => return None,
        })
    }

    fn respond(
        path: &str,
        quirks: Quirks,
        board: &Mutex<Board>,
        request: ApiRequest,
    ) -> ApiResponse {
        let command = request.message.expect("a command");
        let name = any_type_name(&command)
            .rsplit('.')
            .next()
            .unwrap()
            .to_string();
        let mut board = board.lock().unwrap();
        if name != "EndCommit" {
            board.sent.push(name.clone());
        }
        let path = board.open_path.as_deref().unwrap_or(path);
        // Path-bearing IPC never substitutes another board (DEV.md,
        // `wrong_document`), so the double answers only commands that name
        // the board it holds, as KiCad answers only for documents it has open.
        if let Some(document) = named_document(&name, &command)
            && document.as_ref() != Some(&board_document(path))
        {
            board.sent.push(format!("{name}:wrong_document"));
            return reply(
                ApiStatusCode::AsBadRequest,
                "the double holds no such document",
                None,
            );
        }
        match name.as_str() {
            "GetOpenDocuments" if board.no_documents.is_some() => {
                reply(board.no_documents.unwrap(), "no documents", None)
            }
            "GetOpenDocuments" => ok(pack_any(
                &command::GetOpenDocumentsResponse {
                    documents: vec![board_document(path)],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )),
            "GetNets" if board.net_b_name.is_some() => {
                ok(pack_any(&board.nets(), "kiapi.board.commands.NetsResponse"))
            }
            "GetVersion" => {
                let major = if board.kicad_11 { 11 } else { 10 };
                ok(crate::tools::pcb_board::board_mock::kicad_version(&command, major).unwrap())
            }
            "GetNets" => ok(recorded("kiapi.board.commands.NetsResponse", NETS)),
            "GetBoardEnabledLayers" => ok(recorded(
                "kiapi.board.commands.BoardEnabledLayersResponse",
                ENABLED_LAYERS,
            )),
            "SaveDocumentToString" => {
                let asked =
                    command::SaveDocumentToString::decode(command.value.as_slice()).unwrap();
                let mut contents = board.text.clone().unwrap_or_else(|| BOARD_TEXT.to_string());
                // The second `CreateItems` puts the removed items back.
                if quirks.put_back_loses_mask && board.created.len() < 2 {
                    let uuid = format!("(uuid \"{LONE_TRACK}\")");
                    assert!(contents.contains(&uuid));
                    contents = contents.replace(&uuid, &format!("(solder_mask_margin 0.1) {uuid}"));
                }
                ok(pack_any(
                    &command::SavedDocumentResponse {
                        document: asked.document,
                        contents,
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                ))
            }
            "GetNetClassForNets" => {
                let nets = board.nets();
                let class = net_class(board.clearance_mm.unwrap_or(0.2));
                ok(pack_any(
                    &kiapi::board::commands::NetClassForNetsResponse {
                        classes: nets
                            .nets
                            .into_iter()
                            .map(|net| (net.name, class.clone()))
                            .collect(),
                    },
                    "kiapi.board.commands.NetClassForNetsResponse",
                ))
            }
            "BeginCommit" if quirks.lose_begin_reply => reply(ApiStatusCode::AsOk, "", None),
            "GetItemsById"
                if quirks.lose_lookup_in_commit
                    && board.sent.iter().any(|s| s == "BeginCommit") =>
            {
                ApiResponse::default()
            }
            "CreateItems" if quirks.lose_create_reply => reply(ApiStatusCode::AsOk, "", None),
            "BeginCommit" => {
                if let Some(own) = board.own_at_begin.take() {
                    board.own = own;
                }
                ok(pack_any(
                    &command::BeginCommitResponse {
                        id: Some(kiapi::common::types::Kiid {
                            value: "commit-95".to_string(),
                        }),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                ))
            }
            "CreateItems" => {
                let asked = command::CreateItems::decode(command.value.as_slice()).unwrap();
                let mut kicad = command::CreateItemsResponse::decode(CREATED).unwrap();
                kicad
                    .created_items
                    .extend(
                        held_arcs()
                            .into_iter()
                            .map(|arc| command::ItemCreationResult {
                                status: Some(command::ItemStatus {
                                    code: command::ItemStatusCode::IscOk as i32,
                                    error_message: String::new(),
                                }),
                                item: Some(arc),
                            }),
                    );
                let mut results = Vec::new();
                let mut via_seen = false;
                for item in &asked.items {
                    // Only an item put back comes with its KIID.
                    if routed(item).id().is_some() {
                        results.push(put_back(&mut board, quirks, item));
                        continue;
                    }
                    let is_via = any_is(item, "kiapi.board.types.Via");
                    if quirks.refuse_first_via && is_via && !via_seen {
                        via_seen = true;
                        results.push(command::ItemCreationResult {
                            status: Some(command::ItemStatus {
                                code: command::ItemStatusCode::IscInvalidData as i32,
                                error_message: "refused by the test double".to_string(),
                            }),
                            item: None,
                        });
                        continue;
                    }
                    via_seen |= is_via;
                    let Some(result) = kicad.created_items.iter().find(|result| {
                        result.item.as_ref().is_some_and(|created| {
                            created.type_url == item.type_url && place(created) == place(item)
                        })
                    }) else {
                        return reply(
                            ApiStatusCode::AsBadRequest,
                            "the double has no recorded answer for this item",
                            None,
                        );
                    };
                    results.push(result.clone());
                }
                if quirks.first_item_without_kiid {
                    results[0].item = None;
                }
                if quirks.one_result_short {
                    results.pop();
                }
                for (sent, result) in asked.items.iter().zip(&results) {
                    if let Some(item) = &result.item
                        && routed(sent).id().is_none()
                    {
                        board.staged.push(kiid(item));
                    }
                }
                board.created.push(asked);
                ok(pack_any(
                    &command::CreateItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        created_items: results,
                    },
                    "kiapi.common.commands.CreateItemsResponse",
                ))
            }
            "EndCommit" => {
                let end = command::EndCommit::decode(command.value.as_slice()).unwrap();
                if quirks.drop_refused && end.action == command::CommitAction::CmaDrop as i32 {
                    board.sent.push("EndCommit:drop".to_string());
                    return reply(
                        ApiStatusCode::AsBadRequest,
                        "the double refuses to drop",
                        None,
                    );
                }
                let staged = std::mem::take(&mut board.staged);
                let staged_own = std::mem::take(&mut board.staged_own);
                let deleted = std::mem::take(&mut board.staged_deletions);
                let commit = end.action == command::CommitAction::CmaCommit as i32;
                let action = if commit { "commit" } else { "drop" };
                board.sent.push(format!("EndCommit:{action}"));
                if commit && let Some(text) = board.text_after_commit.take() {
                    board.text = Some(text);
                }
                if commit || quirks.drop_keeps_items {
                    board.on_board.retain(|id| !deleted.contains(id));
                    board.own.retain(|item| !deleted.contains(&kiid(item)));
                    board.on_board.extend(staged);
                    board.own.extend(staged_own);
                }
                if commit && quirks.lose_publish_reply {
                    return reply(ApiStatusCode::AsOk, "", None);
                }
                ok(pack_any(
                    &command::EndCommitResponse {},
                    "kiapi.common.commands.EndCommitResponse",
                ))
            }
            "GetItemsById" => {
                if let Some((code, error)) = quirks.lookup_after_delete
                    && !board.deleted.is_empty()
                {
                    return reply(code, error, None);
                }
                let asked = command::GetItemsById::decode(command.value.as_slice()).unwrap();
                let mut kicad = command::GetItemsResponse::decode(READ_BACK).unwrap();
                kicad.items.extend(held_arcs());
                let items: Vec<_> = asked
                    .items
                    .iter()
                    .filter(|id| board.on_board.contains(&id.value))
                    .filter(|id| quirks.omit_from_read_back != Some(id.value.as_str()))
                    .filter_map(|id| kicad.items.iter().find(|item| kiid(item) == id.value))
                    .cloned()
                    .collect();
                let items: Vec<_> = if quirks.read_back_as_requested {
                    let asked: Vec<_> = board
                        .created
                        .iter()
                        .flat_map(|create| create.items.clone())
                        .collect();
                    items
                        .into_iter()
                        .map(|item| as_requested(item, &asked))
                        .collect()
                } else {
                    items
                };
                let is_asked = |id: &str| asked.items.iter().any(|asked| asked.value == id);
                let mut items = items;
                let own = board.own.iter().filter(|item| is_asked(&kiid(item)));
                items.extend(own.cloned());
                let footprints = command::GetItemsResponse::decode(FOOTPRINTS).unwrap();
                items.extend(footprints.items.into_iter().filter(|item| {
                    kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
                        .unwrap()
                        .id
                        .is_some_and(|id| is_asked(&id.value))
                }));
                if items.is_empty() {
                    return reply(
                        ApiStatusCode::AsBadRequest,
                        GET_ITEMS_BY_ID_NONE_FOUND,
                        None,
                    );
                }
                ok(pack_any(
                    &command::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ))
            }
            "DeleteItems" => {
                let asked = command::DeleteItems::decode(command.value.as_slice()).unwrap();
                let ids: Vec<String> = asked.item_ids.into_iter().map(|id| id.value).collect();
                let mut kicad = command::DeleteItemsResponse::decode(DELETED).unwrap();
                kicad
                    .deleted_items
                    .retain(|result| ids.contains(&result.id.as_ref().unwrap().value));
                for item in &board.own {
                    let id = kiid(item);
                    if ids.contains(&id) {
                        kicad.deleted_items.push(command::ItemDeletionResult {
                            id: Some(kiapi::common::types::Kiid { value: id }),
                            status: command::ItemDeletionStatus::IdsOk as i32,
                        });
                    }
                }
                if quirks.delete_refused {
                    for result in &mut kicad.deleted_items {
                        result.status = command::ItemDeletionStatus::IdsImmutable as i32;
                    }
                } else if !quirks.delete_keeps_items {
                    board.staged_deletions.extend(ids.clone());
                }
                board.deleted.push(ids);
                ok(pack_any(
                    &kicad,
                    "kiapi.common.commands.DeleteItemsResponse",
                ))
            }
            "GetItems" if board.busy_item_reads => {
                reply(ApiStatusCode::AsBusy, "KiCad is busy", None)
            }
            "GetPadShapeAsPolygon" if board.refuse_pad_shapes => reply(
                ApiStatusCode::AsBadRequest,
                "the double refuses pad shapes",
                None,
            ),
            "GetItems"
            | "GetBoundingBox"
            | "CheckPadstackPresenceOnLayers"
            | "GetPadShapeAsPolygon" => match copper_check_read(&name, &command, &board) {
                Some(answer) => ok(answer),
                None => reply(
                    ApiStatusCode::AsBadRequest,
                    "the double has no recorded answer for this read",
                    None,
                ),
            },
            _ => reply(ApiStatusCode::AsUnhandled, "", None),
        }
    }

    /// The class KiCad's API gives every net: 0.2 mm tracks, 0.6/0.3 mm vias.
    fn net_class(clearance_mm: f64) -> kiapi::common::project::NetClass {
        use kiapi::board::types::{DrillProperties, PadStack, PadStackLayer};
        use kiapi::common::types::{Distance, Vector2};
        let distance = |mm: f64| Distance {
            value_nm: copperpour_ipc::builders::mm_to_nm(mm),
        };
        let square = |nm: i64| Vector2 { x_nm: nm, y_nm: nm };
        kiapi::common::project::NetClass {
            name: "Default".to_string(),
            board: Some(kiapi::common::project::NetClassBoardSettings {
                clearance: Some(distance(clearance_mm)),
                track_width: Some(distance(0.2)),
                via_stack: Some(PadStack {
                    copper_layers: vec![PadStackLayer {
                        size: Some(square(600_000)),
                        ..Default::default()
                    }],
                    drill: Some(DrillProperties {
                        diameter: Some(square(300_000)),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// The answer for a removed item that is put back, staged when it is
    /// created.
    fn put_back(
        board: &mut Board,
        quirks: Quirks,
        item: &prost_types::Any,
    ) -> command::ItemCreationResult {
        let mut held = item.clone();
        if quirks.change_put_back {
            let mut track = kiapi::board::types::Track::decode(held.value.as_slice()).unwrap();
            track.locked = kiapi::common::types::LockedState::LsLocked as i32;
            held = pack_any(&track, "kiapi.board.types.Track");
        }
        if !quirks.refuse_put_back && !quirks.lose_put_back {
            board.staged_own.push(held);
        }
        let code = if quirks.refuse_put_back {
            command::ItemStatusCode::IscInvalidData
        } else {
            command::ItemStatusCode::IscOk
        };
        command::ItemCreationResult {
            status: Some(command::ItemStatus {
                code: code as i32,
                error_message: String::new(),
            }),
            item: (!quirks.refuse_put_back).then(|| item.clone()),
        }
    }

    /// `item` read back on the net of the item requested at its place.
    fn as_requested(item: prost_types::Any, asked: &[prost_types::Any]) -> prost_types::Any {
        let requested = asked
            .iter()
            .find(|requested| {
                requested.type_url == item.type_url && place(requested) == place(&item)
            })
            .expect("a requested item at the read-back item's place");
        if any_is(&item, "kiapi.board.types.Track") {
            let mut track = kiapi::board::types::Track::decode(item.value.as_slice()).unwrap();
            track.net = kiapi::board::types::Track::decode(requested.value.as_slice())
                .unwrap()
                .net;
            pack_any(&track, "kiapi.board.types.Track")
        } else {
            let mut via = kiapi::board::types::Via::decode(item.value.as_slice()).unwrap();
            via.net = kiapi::board::types::Via::decode(requested.value.as_slice())
                .unwrap()
                .net;
            pack_any(&via, "kiapi.board.types.Via")
        }
    }

    struct Kicad {
        _dir: tempfile::TempDir,
        board_path: std::path::PathBuf,
        board: Arc<Mutex<Board>>,
        handler: McpHandler,
        reports: Arc<crate::test_support::RecordingCaptureSink>,
        _server: MockIpcServer,
    }

    async fn kicad_with(quirks: Quirks) -> Kicad {
        kicad_serving(quirks, crate::tools::ServerConfig::default()).await
    }

    /// The double, served with `cli` as kicad-cli.
    #[cfg(unix)]
    async fn kicad_checking_with(cli: &std::path::Path) -> Kicad {
        let config = crate::tools::ServerConfig {
            kicad_cli: cli.display().to_string(),
            ..Default::default()
        };
        kicad_serving(Quirks::default(), config).await
    }

    async fn kicad_serving(quirks: Quirks, config: crate::tools::ServerConfig) -> Kicad {
        let dir = tempfile::tempdir().unwrap();
        let board_path = dir.path().join("issue96.kicad_pcb");
        std::fs::write(&board_path, "(kicad_pcb (version 20260206))").unwrap();
        let own = [TRACKS, VIAS, ARCS]
            .map(|answer| command::GetItemsResponse::decode(answer).unwrap().items);
        let board = Arc::new(Mutex::new(Board {
            own: own.concat(),
            ..Default::default()
        }));
        let shared = board.clone();
        let path = board_path.to_string_lossy().to_string();
        let server = MockIpcServer::spawn("apply-copper", move |request| {
            respond(&path, quirks, &shared, request)
        });
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..config
        })
        .await
        .unwrap();
        let reports = crate::test_support::RecordingCaptureSink::install(&handler);
        Kicad {
            _dir: dir,
            board_path,
            board,
            handler,
            reports,
            _server: server,
        }
    }

    async fn kicad() -> Kicad {
        kicad_with(Quirks::default()).await
    }

    impl Kicad {
        async fn call(&self, arguments: Value) -> (bool, Value) {
            self.call_tool("apply_copper", arguments).await
        }

        async fn call_tool(&self, tool: &str, mut arguments: Value) -> (bool, Value) {
            if arguments.get("board").is_none() {
                arguments["board"] = json!(self.board_path.to_string_lossy());
            }
            let response = self
                .handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 95,
                    "method": "tools/call",
                    "params": { "name": tool, "arguments": arguments }
                }))
                .await
                .unwrap();
            let result = response.result.unwrap();
            let text = result["content"][0]["text"].as_str().unwrap();
            (
                result["isError"] == json!(true),
                serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
            )
        }

        /// A dry run that must pass; its plan_revision.
        async fn plan(&self, batch: &Value) -> String {
            let (is_error, answer) = self.call(batch.clone()).await;
            assert!(!is_error, "{answer}");
            answer["plan_revision"].as_str().unwrap().to_string()
        }

        /// A dry run, then the apply of its revision, logged from the apply.
        async fn apply(&self, batch: &Value) -> (bool, Value) {
            let revision = self.plan(batch).await;
            self.board.lock().unwrap().sent.clear();
            let mut arguments = batch.clone();
            arguments["dry_run"] = json!(false);
            arguments["expected_plan_revision"] = json!(revision);
            self.call(arguments).await
        }

        fn sent(&self) -> Vec<String> {
            self.board.lock().unwrap().sent.clone()
        }

        fn count(&self, command: &str) -> usize {
            self.sent().iter().filter(|sent| *sent == command).count()
        }

        fn on_board(&self) -> BTreeSet<String> {
            self.board.lock().unwrap().on_board.clone()
        }

        /// The commands sent that open, fill or end a commit.
        fn changes(&self) -> Vec<String> {
            const CHANGES: [&str; 5] = [
                "BeginCommit",
                "DeleteItems",
                "CreateItems",
                "EndCommit:commit",
                "EndCommit:drop",
            ];
            let mut sent = self.sent();
            sent.retain(|sent| CHANGES.contains(&sent.as_str()));
            sent
        }

        /// The board's own item `id` as KiCad holds it, if it does.
        fn own(&self, id: &str) -> Option<prost_types::Any> {
            let board = self.board.lock().unwrap();
            board.own.iter().find(|item| kiid(item) == id).cloned()
        }

        /// Replaces the board's own item `id`.
        fn edit_own(&self, id: &str, edit: impl FnOnce(Item) -> Item) {
            let mut board = self.board.lock().unwrap();
            let item = board.own.iter_mut().find(|item| kiid(item) == id).unwrap();
            *item = edit(routed(item)).pack();
        }

        /// Replaces the board's own item `id` in KiCad's encoding of it.
        fn edit_own_message(
            &self,
            id: &str,
            edit: impl FnOnce(&prost_types::Any) -> prost_types::Any,
        ) {
            let mut board = self.board.lock().unwrap();
            let item = board.own.iter_mut().find(|item| kiid(item) == id).unwrap();
            *item = edit(item);
        }

        /// A context of its own, which keeps no dry run.
        fn ctx(&self) -> crate::tools::ToolContext {
            let address = self._server.address().to_string();
            crate::tools::pcb_board::board_mock::ctx_talking_to(address)
        }

        /// Writes the file `name` beside the board.
        fn write(&self, name: &str, contents: impl AsRef<[u8]>) -> std::path::PathBuf {
            let path = self.board_path.with_file_name(name);
            std::fs::write(&path, contents).unwrap();
            path
        }

        /// Nothing that could change the board reached KiCad.
        fn assert_untouched(&self) {
            let sent = self.sent();
            for command in [
                "SaveDocumentToString",
                "BeginCommit",
                "CreateItems",
                "EndCommit:commit",
                "EndCommit:drop",
                "DeleteItems",
            ] {
                assert!(
                    !sent.iter().any(|s| s == command),
                    "{command} sent: {sent:?}"
                );
            }
            assert!(self.on_board().is_empty());
        }
    }

    fn t1() -> Value {
        json!({ "start": { "x": 130, "y": 90 }, "end": { "x": 135, "y": 90 }, "width": 0.25, "layer": "F.Cu", "net": "NET_D" })
    }

    fn t2() -> Value {
        json!({ "start": { "x": 95, "y": 110 }, "end": { "x": 99.175, "y": 110 }, "width": 0.25, "layer": "F.Cu", "net": "NET_D" })
    }

    fn v1() -> Value {
        json!({ "position": { "x": 135, "y": 90 }, "drill": 0.3, "size": 0.6, "net": "NET_D" })
    }

    fn v2() -> Value {
        json!({ "position": { "x": 109.175, "y": 95 }, "drill": 0.3, "size": 0.6, "net": "NET_D" })
    }

    /// The arc KiCad recorded as [`A1`], clear of other nets' copper here.
    fn a1() -> Value {
        json!({
            "start": { "x": 153.5, "y": 91 }, "mid": { "x": 155, "y": 90 },
            "end": { "x": 156.5, "y": 91 }, "width": 0.25, "layer": "F.Cu", "net": "NET_C"
        })
    }

    /// T1 and V1: clear of other nets' copper.
    fn clear_batch() -> Value {
        json!({ "tracks": [t1()], "vias": [v1()] })
    }

    /// All four: T2 ends on a NET_C pad and V2 sits on a NET_A pad.
    fn full_batch() -> Value {
        json!({ "tracks": [t1(), t2()], "vias": [v1(), v2()] })
    }

    /// `batch`, applied over its copper conflicts.
    fn allowing(mut batch: Value) -> Value {
        batch["allow_copper_conflicts"] = json!(true);
        batch
    }

    fn kind(answer: &Value) -> &str {
        answer["error"]["kind"].as_str().unwrap_or("")
    }

    /// The full batch's copper check: T2 ends on R2 pad 1 and on the NET_C
    /// track leaving it, and V2 sits on R1 pad 1.
    fn full_batch_check() -> Value {
        let on_f_cu = |planned: &str, kind: &str, touched: Value| {
            let mut conflict = json!({
                "planned": planned,
                "planned_kind": kind,
                "planned_net": "NET_D",
                "layer": "F.Cu",
            });
            for (key, value) in touched.as_object().unwrap() {
                conflict[key] = value.clone();
            }
            conflict
        };
        let pad = |reference: &str, net: &str| {
            json!({
                "item_kind": "pad",
                "item_uuid": pad_kiid(reference, "1"),
                "item_net": net,
                "item_reference": reference,
                "item_pad": "1",
            })
        };
        json!({
            "status": "conflicts",
            "conflict_count": 3,
            "conflicts": [
                on_f_cu("tracks[1]", "track", pad("R2", "NET_C")),
                on_f_cu(
                    "tracks[1]",
                    "track",
                    json!({ "item_kind": "track", "item_uuid": R2_TRACK, "item_net": "NET_C" }),
                ),
                on_f_cu("vias[1]", "via", pad("R1", "NET_A")),
            ],
            "coverage": {
                "pad_count": 4,
                "layers": ["F.Cu", "B.Cu"],
                "via_count": 2,
                "track_count": 3,
                "arc_count": 0,
            },
        })
    }

    #[tokio::test]
    async fn a_dry_run_lists_each_item_that_would_touch_another_nets_copper() {
        let kicad = kicad().await;
        let (is_error, answer) = kicad.call(full_batch()).await;
        assert!(!is_error, "{answer}");
        assert_eq!(answer["copper_check"], full_batch_check(), "{answer:#}");
        // No footprint comes near T1 and V1, so no pad outline is read.
        kicad.board.lock().unwrap().sent.clear();
        let (is_error, answer) = kicad.call(clear_batch()).await;
        assert!(!is_error, "{answer}");
        assert_eq!(answer["copper_check"]["status"], "clear", "{answer:#}");
        assert_eq!(answer["copper_check"]["conflicts"], json!([]));
        assert_eq!(answer["copper_check"]["coverage"]["pad_count"], 0);
        assert_eq!(kicad.count("GetPadShapeAsPolygon"), 0, "{:?}", kicad.sent());
        kicad.assert_untouched();
    }

    /// T2's path touches R2 pad 1 and the NET_C track on F.Cu only: on their
    /// net, or on B.Cu, it is clear.
    #[tokio::test]
    async fn copper_of_the_items_own_net_or_on_another_layer_is_clear() {
        let kicad = kicad().await;
        let mut on_net_c = t2();
        on_net_c["net"] = json!("NET_C");
        let mut on_b_cu = t2();
        on_b_cu["layer"] = json!("B.Cu");
        for track in [on_net_c, on_b_cu] {
            let (is_error, answer) = kicad.call(json!({ "tracks": [track] })).await;
            assert!(!is_error, "{answer}");
            assert_eq!(answer["copper_check"]["status"], "clear", "{answer:#}");
        }
        kicad.assert_untouched();
    }

    /// A through via planned beside the board's NET_C via at (120, 100)
    /// meets it on each layer KiCad says that via has copper on.
    #[tokio::test]
    async fn a_board_via_is_tested_on_each_layer_it_has_copper_on() {
        let kicad = kicad().await;
        let mut beside = v1();
        beside["position"] = json!({ "x": 120.5, "y": 100 });
        let on = |layer: &str| {
            json!({
                "planned": "vias[0]",
                "planned_kind": "via",
                "planned_net": "NET_D",
                "layer": layer,
                "item_kind": "via",
                "item_uuid": LONE_VIA,
                "item_net": "NET_C",
            })
        };
        let (is_error, answer) = kicad.call(json!({ "vias": [beside.clone()] })).await;
        assert!(!is_error, "{answer}");
        assert_eq!(
            answer["copper_check"]["conflicts"],
            json!([on("F.Cu"), on("B.Cu")]),
            "{answer:#}"
        );

        kicad.board.lock().unwrap().lone_via_off_b_cu = true;
        let (is_error, answer) = kicad.call(json!({ "vias": [beside] })).await;
        assert!(!is_error, "{answer}");
        assert_eq!(
            answer["copper_check"]["conflicts"],
            json!([on("F.Cu")]),
            "{answer:#}"
        );
        kicad.assert_untouched();
    }

    /// An outline that misses its centred pad is a stale answer from KiCad,
    /// not evidence of clear copper.
    #[tokio::test]
    async fn a_stale_pad_outline_blocks_the_check() {
        let kicad = kicad().await;
        kicad.board.lock().unwrap().stale_outlines = true;
        let (is_error, answer) = kicad.call(json!({ "vias": [v2()] })).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "plan_blocked", "{answer}");
        assert!(
            answer["message"]
                .as_str()
                .unwrap()
                .contains("outline of R1 pad 1 on F.Cu misses its live position"),
            "{answer}"
        );
        kicad.assert_untouched();
    }

    #[tokio::test]
    async fn an_apply_with_conflicts_is_refused_before_anything_is_sent() {
        let kicad = kicad().await;
        let (is_error, answer) = kicad.apply(&full_batch()).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "plan_blocked");
        assert_eq!(answer["copper_check"], full_batch_check(), "{answer:#}");
        assert_eq!(
            answer["error"]["reasons"][0],
            "tracks[1] (track on NET_D) touches R2 pad 1 (NET_C) on F.Cu"
        );
        assert!(
            answer["message"]
                .as_str()
                .unwrap()
                .contains("allow_copper_conflicts: true"),
            "{answer}"
        );
        assert!(
            kicad.reports.captured().is_empty(),
            "a refusal is not reported"
        );
        kicad.assert_untouched();
    }

    /// The double keeps the requested nets in the read-back, so the allowed
    /// batch stands: this tests the warning, not which conflicts KiCad leaves
    /// on their nets. KiCad's recorded answer re-nets T2 and V2
    /// (`a_batch_kicad_stores_on_other_nets_is_removed_and_refused`).
    #[tokio::test]
    async fn allowed_conflicts_are_applied_and_named_in_a_warning() {
        let kicad = kicad_with(Quirks {
            read_back_as_requested: true,
            ..Default::default()
        })
        .await;
        let (is_error, answer) = kicad.apply(&allowing(full_batch())).await;
        assert!(!is_error, "{answer}");
        assert_eq!(answer["copper_check"], full_batch_check(), "{answer:#}");
        assert!(
            answer["warning"]
                .as_str()
                .unwrap()
                .starts_with("Applied with 3 copper conflicts"),
            "{answer}"
        );
        assert_eq!(kicad.on_board().len(), 4);
        assert_eq!(kicad.count("EndCommit:commit"), 1);
    }

    /// Allowing conflicts does not let a batch past a check that found none
    /// because it could not read the pads.
    #[tokio::test]
    async fn a_copper_check_that_cannot_complete_blocks_the_dry_run_and_the_apply() {
        let kicad = kicad().await;
        let mut apply = allowing(full_batch());
        apply["dry_run"] = json!(false);
        apply["expected_plan_revision"] = json!(kicad.plan(&full_batch()).await);
        kicad.board.lock().unwrap().refuse_pad_shapes = true;
        kicad.board.lock().unwrap().sent.clear();
        for arguments in [full_batch(), apply] {
            let (is_error, answer) = kicad.call(arguments).await;
            assert!(is_error, "{answer}");
            assert_eq!(kind(&answer), "plan_blocked", "{answer}");
            assert!(
                answer["message"]
                    .as_str()
                    .unwrap()
                    .contains("the copper check could not complete"),
                "{answer}"
            );
        }
        assert!(
            kicad.reports.captured().is_empty(),
            "a refusal is not reported"
        );
        kicad.assert_untouched();
    }

    #[tokio::test]
    async fn a_busy_kicad_keeps_its_retry_guidance_through_the_copper_check() {
        let kicad = kicad().await;
        kicad.board.lock().unwrap().busy_item_reads = true;
        let (is_error, answer) = kicad.call(full_batch()).await;
        assert!(is_error, "{answer}");
        let recovery = &answer["recovery"];
        assert_eq!(recovery["evidence"]["status"], "AS_BUSY", "{answer:#}");
        assert_eq!(recovery["mutation_outcome"], "none");
        assert_eq!(recovery["retry_safe"], true);
        kicad.assert_untouched();
    }

    #[tokio::test]
    async fn a_dry_run_returns_the_normalized_plan_and_writes_nothing() {
        let kicad = kicad().await;
        let (is_error, answer) = kicad.call(full_batch()).await;
        assert!(!is_error, "{answer}");
        assert_eq!(answer["dry_run"], true);
        assert_eq!(
            (answer["track_count"].clone(), answer["via_count"].clone()),
            (json!(2), json!(2))
        );
        assert_eq!(
            answer["tracks"][1]["end"],
            json!({ "x": 99.175, "y": 110.0 })
        );
        assert_eq!(answer["tracks"][1]["layer"], "F.Cu");
        assert_eq!(
            answer["vias"][1]["position"],
            json!({ "x": 109.175, "y": 95.0 })
        );
        assert_eq!(answer["vias"][1]["net"], "NET_D");
        assert_eq!(answer["vias"][1]["net_code"], 4);
        assert!(
            answer["plan_revision"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
        kicad.assert_untouched();
    }

    /// A via's type and layers reach the plan through `tools/call`; on this
    /// two-layer board a blind via has no inner layer to end on.
    #[tokio::test]
    async fn a_via_span_is_planned_and_checked_against_the_board() {
        let kicad = kicad().await;
        let mut through = v1();
        through["via_type"] = json!("through");
        through["start_layer"] = json!("B.Cu");
        through["end_layer"] = json!("F.Cu");
        let (is_error, answer) = kicad.call(json!({ "vias": [through] })).await;
        assert!(!is_error, "{answer}");
        assert_eq!(answer["vias"][0]["via_type"], "through");
        assert_eq!(answer["vias"][0]["start_layer"], "F.Cu");
        assert_eq!(answer["vias"][0]["end_layer"], "B.Cu");

        let mut blind = v1();
        blind["via_type"] = json!("blind");
        blind["start_layer"] = json!("F.Cu");
        blind["end_layer"] = json!("In1.Cu");
        let (is_error, answer) = kicad.call(json!({ "vias": [blind] })).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "invalid_argument");
        assert_eq!(answer["error"]["field"], "vias[0].end_layer");

        let mut unknown = v1();
        unknown["via_type"] = json!("laser");
        let (is_error, answer) = kicad.call(json!({ "vias": [unknown] })).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "invalid_argument");
        kicad.assert_untouched();
    }

    #[tokio::test]
    async fn an_apply_without_a_revision_sends_nothing() {
        let kicad = kicad().await;
        let mut arguments = clear_batch();
        arguments["dry_run"] = json!(false);
        let (is_error, answer) = kicad.call(arguments).await;
        assert!(is_error);
        assert_eq!(kind(&answer), "invalid_argument");
        assert_eq!(answer["error"]["field"], "expected_plan_revision");
        assert!(kicad.sent().is_empty(), "{:?}", kicad.sent());
    }

    #[tokio::test]
    async fn an_apply_with_a_stale_revision_writes_nothing() {
        let kicad = kicad().await;
        kicad.plan(&clear_batch()).await;
        let mut arguments = clear_batch();
        arguments["dry_run"] = json!(false);
        arguments["expected_plan_revision"] = json!("sha256:stale");
        let (is_error, answer) = kicad.call(arguments).await;
        assert!(is_error);
        assert_eq!(kind(&answer), "stale_target");
        kicad.assert_untouched();
    }

    #[tokio::test]
    async fn a_net_renamed_after_the_dry_run_makes_the_apply_stale() {
        let kicad = kicad().await;
        let revision = kicad.plan(&clear_batch()).await;
        kicad.board.lock().unwrap().net_b_name = Some("NET_B2");
        let mut arguments = clear_batch();
        arguments["dry_run"] = json!(false);
        arguments["expected_plan_revision"] = json!(revision);
        let (is_error, answer) = kicad.call(arguments).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "stale_target");
        kicad.assert_untouched();
    }

    /// An apply that omits tracks, arcs and vias, by the revision alone.
    fn by_revision(revision: &str) -> Value {
        json!({ "dry_run": false, "expected_plan_revision": revision })
    }

    #[tokio::test]
    async fn a_dry_run_plan_is_applied_by_its_revision_alone() {
        let kicad = kicad().await;
        let revision = kicad.plan(&clear_batch()).await;
        kicad.board.lock().unwrap().sent.clear();

        // A dry run, or an apply that sends an array, never takes the kept plan.
        let (is_error, answer) = kicad
            .call(json!({ "expected_plan_revision": revision }))
            .await;
        assert!(is_error, "{answer}");
        assert_eq!(answer["error"]["field"], "tracks", "{answer}");
        for (key, item) in [
            ("tracks", t1()),
            ("arcs", a1()),
            ("vias", v1()),
            ("remove", json!(R2_TRACK)),
        ] {
            let mut one_array = by_revision(&revision);
            one_array[key] = json!([item]);
            let (is_error, answer) = kicad.call(one_array).await;
            assert!(is_error, "{key}: {answer}");
            assert_eq!(kind(&answer), "stale_target", "{key}: {answer}");
        }
        kicad.assert_untouched();

        let (is_error, answer) = kicad.call(by_revision(&revision)).await;
        assert!(!is_error, "{answer}");
        assert_eq!(answer["plan_revision"], json!(revision));
        assert_eq!(answer["source"], "ipc_readback");
        assert_eq!(answer["tracks"][0]["uuid"], T1);
        assert_eq!(answer["tracks"][0]["end"], json!({ "x": 135.0, "y": 90.0 }));
        assert_eq!(answer["vias"][0]["uuid"], V1);
        assert_eq!(
            answer["vias"][0]["position"],
            json!({ "x": 135.0, "y": 90.0 })
        );
        assert_eq!(
            kicad.on_board(),
            BTreeSet::from([T1.to_string(), V1.to_string()])
        );
    }

    #[tokio::test]
    async fn a_revision_alone_that_names_no_kept_plan_sends_nothing() {
        let kicad = kicad().await;
        let (is_error, answer) = kicad.call(by_revision("sha256:unknown")).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "invalid_argument");
        assert_eq!(answer["error"]["field"], "expected_plan_revision");
        let message = answer["message"].as_str().unwrap();
        assert!(
            message.contains("no dry-run plan with that revision")
                && message.contains(
                    "send tracks, arcs, vias and remove with the revision, or dry-run again"
                )
                && message.contains("plan_routed_board_import, run that tool again"),
            "{message}"
        );
        assert!(kicad.sent().is_empty(), "{:?}", kicad.sent());
        assert!(kicad.reports.captured().is_empty());
    }

    #[tokio::test]
    async fn a_kept_plan_is_checked_against_the_board_again() {
        let kicad = kicad().await;
        let revision = kicad.plan(&clear_batch()).await;
        kicad.board.lock().unwrap().net_b_name = Some("NET_B2");
        kicad.board.lock().unwrap().sent.clear();
        let (is_error, answer) = kicad.call(by_revision(&revision)).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "stale_target");
        assert!(
            answer["message"]
                .as_str()
                .unwrap()
                .starts_with("The plan revision is stale"),
            "{answer}"
        );
        kicad.assert_untouched();
        assert!(kicad.reports.captured().is_empty());
    }

    #[tokio::test]
    async fn a_kept_plan_for_another_board_is_refused_before_ipc() {
        let mut kicad = kicad().await;
        let mut track = t1();
        track["net"] = json!("NET_B");
        let revision = kicad.plan(&json!({ "tracks": [track] })).await;

        let other_path = kicad.board_path.with_file_name("other.kicad_pcb");
        std::fs::copy(&kicad.board_path, &other_path).unwrap();
        kicad.board_path = other_path;
        {
            let mut board = kicad.board.lock().unwrap();
            board.open_path = Some(kicad.board_path.to_string_lossy().into_owned());
            board.net_b_name = Some("NET_B2");
            board.sent.clear();
        }

        let (is_error, answer) = kicad.call(by_revision(&revision)).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "stale_target", "{answer}");
        assert_eq!(answer["error"]["target"], json!(kicad.board_path));
        let message = answer["message"].as_str().unwrap();
        assert!(
            message.contains("belongs to a different board path"),
            "{message}"
        );
        assert!(!answer.to_string().contains("NET_B"), "{answer}");
        assert!(kicad.sent().is_empty(), "{:?}", kicad.sent());
        assert!(kicad.reports.captured().is_empty());
    }

    /// The plan of a file, by its relative and its absolute path, is the plan
    /// the same fields give in the call; both ways of applying it apply it.
    #[tokio::test]
    async fn a_plan_from_a_file_is_the_plan_of_the_same_arguments() {
        let mut batch = clear_batch();
        batch["arcs"] = json!([a1()]);
        batch["remove"] = json!([LONE_TRACK]);
        for by_file in [true, false] {
            let kicad = kicad().await;
            let (is_error, mut in_call) = kicad.call(batch.clone()).await;
            assert!(!is_error, "{in_call}");
            let path = kicad.write("plan.json", batch.to_string());
            let path = path.canonicalize().unwrap();
            let shown = json!(display_path(&path));
            let mut revision = Value::Null;
            for file in [json!(path), json!("plan.json")] {
                let (is_error, mut answer) = kicad.call(json!({ "file": file })).await;
                assert!(!is_error, "{answer}");
                assert_eq!(answer["file"].take(), shown);
                revision = answer["plan_revision"].take();
                in_call["file"] = Value::Null;
                in_call["plan_revision"] = Value::Null;
                assert_eq!(answer, in_call);
            }
            let mut apply = by_revision(revision.as_str().unwrap());
            if by_file {
                apply["file"] = json!("plan.json");
            }
            let (is_error, applied) = kicad.call(apply).await;
            assert!(!is_error, "{applied}");
            assert_eq!(applied["file"], shown);
            assert_eq!(applied["plan_revision"], revision);
            assert_eq!(
                kicad.on_board(),
                [T1, V1, A1].map(str::to_string).into_iter().collect()
            );
            assert!(kicad.own(LONE_TRACK).is_none());
        }
    }

    /// The file must lie in the board's directory once links are resolved; a
    /// link that stays there is as good as the file.
    #[tokio::test]
    async fn a_plan_file_outside_the_boards_directory_is_refused() {
        let kicad = kicad().await;
        let elsewhere = tempfile::tempdir().unwrap();
        let outside = elsewhere.path().join("plan.json");
        std::fs::write(&outside, clear_batch().to_string()).unwrap();
        let name = elsewhere.path().file_name().unwrap().to_str().unwrap();
        #[cfg_attr(not(unix), expect(unused_mut))]
        let mut files = vec![json!(outside), json!(format!("../{name}/plan.json"))];
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&outside, kicad.board_path.with_file_name("link.json")).unwrap();
            symlink(elsewhere.path(), kicad.board_path.with_file_name("linked")).unwrap();
            files.extend([json!("link.json"), json!("linked/plan.json")]);
        }
        for file in files {
            let (is_error, answer) = kicad.call(json!({ "file": file })).await;
            assert!(is_error, "{file}: {answer}");
            assert_eq!(kind(&answer), "invalid_argument", "{file}: {answer}");
            assert_eq!(answer["error"]["field"], "file");
            let message = answer["message"].as_str().unwrap();
            assert!(
                message.contains("outside the board's directory"),
                "{message}"
            );
        }
        assert!(kicad.sent().is_empty(), "{:?}", kicad.sent());

        #[cfg(unix)]
        {
            let path = kicad.write("plan.json", clear_batch().to_string());
            let inside = kicad.board_path.with_file_name("inside.json");
            std::os::unix::fs::symlink("plan.json", inside).unwrap();
            let (is_error, answer) = kicad.call(json!({ "file": "inside.json" })).await;
            assert!(!is_error, "{answer}");
            assert_eq!(answer["file"], json!(path.canonicalize().unwrap()));
        }
    }

    /// Only a board file has a directory to read from: another path in
    /// `board` would open that path's directory.
    #[tokio::test]
    async fn a_plan_file_is_read_only_beside_a_board_file() {
        let kicad = kicad().await;
        let plan = kicad.write("plan.json", clear_batch().to_string());
        let revision = kicad.plan(&json!({ "file": plan })).await;
        kicad.board.lock().unwrap().sent.clear();
        let beside = |name: &str| kicad.board_path.with_file_name(name);
        std::fs::create_dir(beside("folder")).unwrap();
        std::fs::create_dir(beside("folder.kicad_pcb")).unwrap();
        std::fs::write(beside("notes.txt"), "").unwrap();
        #[cfg_attr(not(unix), expect(unused_mut))]
        let mut boards = vec![
            beside("folder"),
            beside("folder.kicad_pcb"),
            beside("notes.txt"),
            beside("absent.kicad_pcb"),
            std::path::PathBuf::from("/"),
        ];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("notes.txt", beside("link.kicad_pcb")).unwrap();
            boards.push(beside("link.kicad_pcb"));
        }
        for board in boards {
            let dry_run = json!({ "board": board, "file": plan });
            let mut apply = by_revision(&revision);
            apply["board"] = json!(board);
            apply["file"] = json!(plan);
            for arguments in [dry_run, apply] {
                let (is_error, answer) = kicad.call(arguments).await;
                assert!(is_error, "{}: {answer}", board.display());
                assert_eq!(kind(&answer), "invalid_argument", "{answer}");
                assert_eq!(answer["error"]["field"], "board", "{answer}");
            }
        }
        assert!(kicad.sent().is_empty(), "{:?}", kicad.sent());
    }

    #[tokio::test]
    async fn a_plan_file_that_cannot_be_read_is_refused_with_the_reason() {
        let kicad = kicad().await;
        std::fs::create_dir(kicad.board_path.with_file_name("folder.json")).unwrap();
        let large = std::fs::File::create(kicad.board_path.with_file_name("large.json")).unwrap();
        large.set_len(8 * 1024 * 1024 + 1).unwrap();
        kicad.write("bytes.json", b"{\"tracks\": \"\xff\"}");
        kicad.write("text.json", "tracks: []");
        kicad.write("array.json", "[]");
        #[cfg_attr(not(unix), expect(unused_mut))]
        let mut files = vec![
            ("absent.json", "file_not_found", "does not exist"),
            ("nul\0.json", "invalid_argument", "cannot be resolved"),
            ("folder.json", "invalid_argument", "is not a regular file"),
            ("large.json", "invalid_argument", "larger than 8 MiB"),
            ("bytes.json", "malformed_file", "not UTF-8"),
            ("text.json", "malformed_file", "not JSON"),
            ("array.json", "malformed_file", "one JSON object"),
        ];
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = kicad.write("locked.json", clear_batch().to_string());
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
            // Listed but not searched, so that the test folder can be removed.
            let closed = kicad.board_path.with_file_name("closed");
            std::fs::create_dir(&closed).unwrap();
            std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o600)).unwrap();
            if std::fs::read(&path).is_ok() {
                eprintln!("witness unavailable: mode bits did not prevent reading");
            } else {
                files.push(("locked.json", "file_not_found", "cannot be read"));
                files.push(("closed/plan.json", "file_not_found", "cannot be read"));
            }
        }
        for (file, code, words) in files {
            let (is_error, answer) = kicad.call(json!({ "file": file })).await;
            assert!(is_error, "{file}: {answer}");
            assert_eq!(kind(&answer), code, "{file}: {answer}");
            if code == "invalid_argument" {
                assert_eq!(answer["error"]["field"], "file", "{file}: {answer}");
            }
            let message = answer["message"].as_str().unwrap();
            assert!(
                message.contains(words) && message.contains(file),
                "{message}"
            );
        }
        assert!(kicad.sent().is_empty(), "{:?}", kicad.sent());
        assert!(kicad.reports.captured().is_empty());
    }

    /// Whatever refuses it (the input schema, the parser, the board), a fault
    /// in a file has the field and the reason it has in the call.
    #[tokio::test]
    async fn a_fault_in_a_plan_file_is_refused_as_in_the_call() {
        let kicad = kicad().await;
        let edited = |mut item: Value, key: &str, value: Value| {
            item[key] = value;
            item
        };
        let mut netless = t1();
        netless.as_object_mut().unwrap().remove("net");
        for plan in [
            json!({ "tracks": [t1(), edited(t1(), "width", json!(0))] }),
            json!({ "tracks": [edited(t1(), "layr", json!("F.Cu"))] }),
            json!({ "vias": [edited(v1(), "via_typ", json!("blind"))] }),
            json!({ "tracks": [netless] }),
            json!({ "tracks": t1() }),
            json!({ "tracks": [edited(t1(), "end", t1()["start"].clone())] }),
            json!({ "vias": [edited(v1(), "drill", json!(0.6))] }),
            json!({ "remove": [LONE_TRACK, LONE_TRACK] }),
            json!({ "tracks": [] }),
            json!({ "tracks": [edited(t1(), "net", json!("NET_X"))] }),
            json!({ "tracks": [edited(t1(), "layer", json!("In1.Cu"))] }),
        ] {
            let (is_error, in_call) = kicad.call(plan.clone()).await;
            assert!(is_error, "{plan}: {in_call}");
            assert_eq!(kind(&in_call), "invalid_argument", "{plan}: {in_call}");
            let path = kicad.write("plan.json", plan.to_string());
            let (is_error, in_file) = kicad.call(json!({ "file": "plan.json" })).await;
            assert!(is_error, "{plan}: {in_file}");
            assert_eq!(in_file["error"], in_call["error"], "{plan}");
            let message = in_file["message"].as_str().unwrap();
            let shown = display_path(&path.canonicalize().unwrap());
            assert!(message.contains(&shown), "{message}");
        }

        // The schema's reason quotes a value of the wrong type: not all of it.
        kicad.write(
            "plan.json",
            json!({ "tracks": { "0": vec![t1(); 100] } }).to_string(),
        );
        let (_, answer) = kicad.call(json!({ "file": "plan.json" })).await;
        assert_eq!(answer["error"]["field"], "tracks", "{answer}");
        assert!(answer.to_string().len() < 2000, "{answer}");
        kicad.assert_untouched();
    }

    /// A key a file may not have is refused by name, be it an argument of the
    /// call, and so is a call that gives a file and part of a plan.
    #[tokio::test]
    async fn a_plan_file_holds_the_whole_plan_and_nothing_else() {
        let kicad = kicad().await;
        for key in ["track", "board", "file", "dry_run"] {
            let mut plan = clear_batch();
            plan[key] = json!(false);
            kicad.write("plan.json", plan.to_string());
            let (is_error, answer) = kicad.call(json!({ "file": "plan.json" })).await;
            assert!(is_error, "{key}: {answer}");
            assert_eq!(kind(&answer), "invalid_argument", "{key}: {answer}");
            assert_eq!(answer["error"]["field"], key, "{answer}");
        }
        kicad.write("plan.json", clear_batch().to_string());
        for key in ["tracks", "arcs", "vias", "remove"] {
            let (is_error, answer) = kicad.call(json!({ "file": "plan.json", key: [] })).await;
            assert!(is_error, "{key}: {answer}");
            assert_eq!(kind(&answer), "invalid_argument", "{key}: {answer}");
            assert_eq!(answer["error"]["field"], "file", "{answer}");
            assert!(
                answer["message"].as_str().unwrap().contains(key),
                "{answer}"
            );
        }
        assert!(kicad.sent().is_empty(), "{:?}", kicad.sent());
    }

    /// Changed since the dry run, if only by a space, or gone, the file stops
    /// the apply before KiCad is asked anything, named in the call or not. A
    /// server that no longer keeps the dry run goes by the revision.
    #[tokio::test]
    async fn a_plan_file_changed_since_the_dry_run_stops_the_apply() {
        let kicad = kicad().await;
        let (as_planned, changed) = (clear_batch().to_string(), format!("{} ", clear_batch()));
        let path = kicad.write("plan.json", &as_planned);
        let revision = kicad.plan(&json!({ "file": "plan.json" })).await;
        let alone = by_revision(&revision);
        let mut named = alone.clone();
        named["file"] = json!("plan.json");
        kicad.board.lock().unwrap().sent.clear();

        kicad.write("plan.json", &changed);
        for apply in [&alone, &named] {
            let (is_error, answer) = kicad.call(apply.clone()).await;
            assert!(is_error, "{answer}");
            assert_eq!(kind(&answer), "stale_target", "{answer}");
            assert_eq!(
                answer["error"]["target"],
                json!(path.canonicalize().unwrap())
            );
        }
        std::fs::remove_file(&path).unwrap();
        for (apply, code) in [(&alone, "stale_target"), (&named, "file_not_found")] {
            let (is_error, answer) = kicad.call(apply.clone()).await;
            assert!(is_error, "{answer}");
            assert_eq!(kind(&answer), code, "{answer}");
        }
        assert!(kicad.sent().is_empty(), "{:?}", kicad.sent());

        kicad.write("plan.json", &changed);
        named["board"] = json!(kicad.board_path);
        let result = super::handle_apply_copper(&named, &kicad.ctx())
            .await
            .unwrap();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("stale_target")
        );
        kicad.assert_untouched();

        kicad.write("plan.json", &as_planned);
        let (is_error, answer) = kicad.call(alone).await;
        assert!(!is_error, "{answer}");
    }

    #[tokio::test]
    async fn a_refusal_for_conflicts_names_the_plan_file() {
        let kicad = kicad().await;
        let path = kicad.write("plan.json", full_batch().to_string());
        let (is_error, answer) = kicad.apply(&json!({ "file": "plan.json" })).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "plan_blocked", "{answer}");
        assert_eq!(answer["copper_check"], full_batch_check(), "{answer:#}");
        let shown = display_path(&path.canonicalize().unwrap());
        assert_eq!(answer["file"], json!(shown));
        kicad.assert_untouched();
    }

    /// `limit` cuts each list of the answers and nothing else: the revision,
    /// the kept plan and the commit take every item.
    #[tokio::test]
    async fn limit_bounds_only_the_listed_items() {
        let kicad = kicad().await;
        let mut batch = clear_batch();
        batch["arcs"] = json!([a1()]);
        batch["remove"] = json!([LONE_TRACK, LONE_VIA]);
        let revision = kicad.plan(&batch).await;
        let mut many = clear_batch();
        many["tracks"] = json!(vec![many["tracks"][0].clone(); 51]);
        let (is_error, by_default) = kicad.call(many).await;
        assert!(!is_error, "{by_default}");
        assert_eq!(by_default["track_count"], 51, "{by_default}");
        assert_eq!(by_default["track_shown"], 50, "{by_default}");
        assert_eq!(by_default["track_truncated"], true, "{by_default}");
        batch["limit"] = json!(0);
        let (is_error, planned) = kicad.call(batch).await;
        assert!(!is_error, "{planned}");
        assert_eq!(planned["plan_revision"], json!(revision));
        let mut apply = by_revision(&revision);
        apply["limit"] = json!(0);
        let (is_error, applied) = kicad.call(apply).await;
        assert!(!is_error, "{applied}");
        for answer in [&planned, &applied] {
            for (key, noun, count) in [
                ("tracks", "track", 1),
                ("arcs", "arc", 1),
                ("vias", "via", 1),
                ("removed", "removed", 2),
            ] {
                assert_eq!(answer[format!("{noun}_count")], count, "{answer}");
                assert_eq!(answer[format!("{noun}_shown")], 0, "{answer}");
                assert_eq!(answer[format!("{noun}_truncated")], true, "{answer}");
                assert_eq!(answer[key].as_array().unwrap().len(), 0, "{answer}");
            }
        }
        assert_eq!(
            kicad.on_board(),
            [T1, V1, A1].map(str::to_string).into_iter().collect()
        );
        assert!(kicad.own(LONE_TRACK).is_none() && kicad.own(LONE_VIA).is_none());
    }

    #[tokio::test]
    async fn a_direct_call_with_a_bad_limit_is_refused() {
        let kicad = kicad().await;
        let mut arguments = clear_batch();
        arguments["board"] = json!(kicad.board_path);
        arguments["limit"] = json!(-1);
        let result = super::handle_apply_copper(&arguments, &kicad.ctx())
            .await
            .unwrap();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument")
        );
        assert!(kicad.sent().is_empty(), "{:?}", kicad.sent());
    }

    #[tokio::test]
    async fn a_clear_batch_is_one_commit_reported_from_the_read_back() {
        let kicad = kicad().await;
        let (is_error, answer) = kicad.apply(&clear_batch()).await;
        assert!(!is_error, "{answer}");
        assert_eq!(answer["dry_run"], false);
        assert_eq!(
            (answer["track_count"].clone(), answer["via_count"].clone()),
            (json!(1), json!(1))
        );
        assert_eq!(answer["tracks"][0]["uuid"], T1);
        assert_eq!(answer["tracks"][0]["net"], "NET_D");
        assert_eq!(answer["tracks"][0]["end"], json!({ "x": 135.0, "y": 90.0 }));
        assert_eq!(answer["vias"][0]["uuid"], V1);
        assert_eq!(answer["vias"][0]["net"], "NET_D");
        assert_eq!(answer["vias"][0]["drill"], json!(0.3));
        assert_eq!(answer["vias"][0]["via_type"], "through");
        assert_eq!(answer["vias"][0]["start_layer"], "F.Cu");
        assert_eq!(answer["vias"][0]["end_layer"], "B.Cu");
        assert_eq!(answer["source"], "ipc_readback");
        assert_eq!(answer["copper_check"]["status"], "clear", "{answer:#}");
        assert!(answer.get("warning").is_none(), "{answer}");
        for (command, times) in [
            ("BeginCommit", 1),
            ("CreateItems", 1),
            ("EndCommit:commit", 1),
            ("EndCommit:drop", 0),
            ("GetItemsById", 1),
            ("DeleteItems", 0),
        ] {
            assert_eq!(kicad.count(command), times, "{command}: {:?}", kicad.sent());
        }
        assert_eq!(
            kicad.on_board(),
            BTreeSet::from([T1.to_string(), V1.to_string()])
        );

        // The one CreateItems carried the request in nanometres.
        let created = kicad.board.lock().unwrap().created[0].clone();
        let track = kiapi::board::types::Track::decode(created.items[0].value.as_slice()).unwrap();
        let nm = |x_nm, y_nm| Some(kiapi::common::types::Vector2 { x_nm, y_nm });
        assert_eq!(track.start, nm(130_000_000, 90_000_000));
        assert_eq!(track.end, nm(135_000_000, 90_000_000));
        assert_eq!(track.width.unwrap().value_nm, 250_000);
        assert_eq!(track.layer, kiapi::board::types::BoardLayer::BlFCu as i32);
        assert_eq!(track.net.unwrap().name, "NET_D");
        let via = kiapi::board::types::Via::decode(created.items[1].value.as_slice()).unwrap();
        assert_eq!(via.position, nm(135_000_000, 90_000_000));
        assert_eq!(via.r#type, kiapi::board::types::ViaType::VtThrough as i32);
        let stack = via.pad_stack.unwrap();
        assert_eq!(stack.drill.unwrap().diameter, nm(300_000, 300_000));
        assert_eq!(stack.copper_layers[0].size, nm(600_000, 600_000));
    }

    #[tokio::test]
    async fn an_arc_is_created_between_the_tracks_and_the_vias_and_read_back() {
        let kicad = kicad().await;
        let batch = json!({ "tracks": [t1()], "arcs": [a1()], "vias": [v1()] });
        let (is_error, plan) = kicad.call(batch.clone()).await;
        assert!(!is_error, "{plan}");
        assert_eq!(plan["arc_count"], 1);
        assert_eq!(plan["arcs"][0]["mid"], json!({ "x": 155.0, "y": 90.0 }));
        assert_eq!(plan["arcs"][0]["net"], "NET_C");
        assert_eq!(plan["copper_check"]["status"], "clear", "{plan:#}");
        kicad.assert_untouched();

        let (is_error, answer) = kicad.apply(&batch).await;
        assert!(!is_error, "{answer}");
        assert_eq!(answer["arc_count"], 1);
        assert_eq!(
            answer["arcs"],
            json!([{
                "uuid": A1,
                "start": { "x": 153.5, "y": 91.0 },
                "mid": { "x": 155.0, "y": 90.0 },
                "end": { "x": 156.5, "y": 91.0 },
                "width": 0.25,
                "layer": "F.Cu",
                "net": "NET_C",
            }])
        );
        assert_eq!(
            kicad.on_board(),
            BTreeSet::from([T1, A1, V1].map(String::from))
        );
        let sent = kicad.board.lock().unwrap().created[0].items.clone();
        let kinds: Vec<&str> = sent.iter().map(|item| routed(item).kind()).collect();
        assert_eq!(kinds, ["track", "arc", "via"]);
    }

    /// The arc bends into R1 pad 1 (NET_A), then one into the NET_C via at
    /// (120, 100), between ends that stay clear of it, as the straight track
    /// between them does.
    #[tokio::test]
    async fn an_arc_is_tested_along_its_curve() {
        let kicad = kicad().await;
        let mut arc = t1();
        arc["start"] = json!({ "x": 107.675, "y": 96 });
        arc["end"] = json!({ "x": 110.675, "y": 96 });
        let straight = arc.clone();
        arc["mid"] = json!({ "x": 109.175, "y": 95 });
        let (is_error, answer) = kicad
            .call(json!({ "tracks": [straight], "arcs": [arc] }))
            .await;
        assert!(!is_error, "{answer}");
        let conflicts = answer["copper_check"]["conflicts"].as_array().unwrap();
        assert_eq!(conflicts.len(), 1, "{answer:#}");
        assert_eq!(conflicts[0]["planned"], "arcs[0]");
        assert_eq!(conflicts[0]["planned_kind"], "arc");
        assert_eq!(conflicts[0]["item_uuid"], json!(pad_kiid("R1", "1")));

        let mut arc = t1();
        arc["start"] = json!({ "x": 117, "y": 102 });
        arc["end"] = json!({ "x": 123, "y": 102 });
        let straight = arc.clone();
        arc["mid"] = json!({ "x": 120, "y": 100 });
        let (is_error, answer) = kicad
            .call(json!({ "tracks": [straight], "arcs": [arc] }))
            .await;
        assert!(!is_error, "{answer}");
        let conflicts = answer["copper_check"]["conflicts"].as_array().unwrap();
        assert_eq!(conflicts.len(), 1, "{answer:#}");
        assert_eq!(conflicts[0]["planned"], "arcs[0]");
        assert_eq!(conflicts[0]["item_kind"], "via");
        assert_eq!(conflicts[0]["item_net"], "NET_C");
    }

    #[tokio::test]
    async fn a_batch_kicad_stores_on_other_nets_is_removed_and_refused() {
        let kicad = kicad().await;
        let (is_error, answer) = kicad.apply(&allowing(full_batch())).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "plan_blocked");
        let reasons: Vec<&str> = answer["error"]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reason| reason.as_str().unwrap())
            .collect();
        assert_eq!(reasons.len(), 2, "{reasons:?}");
        assert!(reasons[0].starts_with("tracks[1] "), "{}", reasons[0]);
        assert!(
            reasons[0].contains(T2) && reasons[0].contains("net 'NET_C'"),
            "{}",
            reasons[0]
        );
        assert!(reasons[1].starts_with("vias[1] "), "{}", reasons[1]);
        assert!(
            reasons[1].contains(V2) && reasons[1].contains("net 'NET_A'"),
            "{}",
            reasons[1]
        );
        // The whole batch went, in a second commit, and the board holds none of it.
        assert_eq!(
            kicad.board.lock().unwrap().deleted,
            [[T1, T2, V1, V2].map(String::from).to_vec()]
        );
        assert!(kicad.on_board().is_empty());
        for (command, times) in [
            ("BeginCommit", 2),
            ("CreateItems", 1),
            ("EndCommit:commit", 2),
            ("DeleteItems", 1),
            ("GetItemsById", 2),
        ] {
            assert_eq!(kicad.count(command), times, "{command}: {:?}", kicad.sent());
        }
    }

    #[tokio::test]
    async fn a_removal_the_board_does_not_confirm_is_uncertain_with_the_kiids() {
        let kicad = kicad_with(Quirks {
            delete_keeps_items: true,
            ..Default::default()
        })
        .await;
        let (is_error, answer) = kicad.apply(&allowing(full_batch())).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "mutation_outcome_uncertain");
        let reason = answer["error"]["reason"].as_str().unwrap();
        for kiid in [T1, T2, V1, V2] {
            assert!(reason.contains(kiid), "{kiid} missing from {reason}");
        }
        assert!(reason.contains("still finds 4 of its 4 items"), "{reason}");
        assert_eq!(
            kicad.reports.captured().len(),
            1,
            "an uncertain outcome is reported"
        );
    }

    #[tokio::test]
    async fn only_kicads_none_found_answer_proves_the_items_gone() {
        for refusal in [
            (ApiStatusCode::AsBadRequest, "the board is being rebuilt"),
            (ApiStatusCode::AsBusy, GET_ITEMS_BY_ID_NONE_FOUND),
        ] {
            let kicad = kicad_with(Quirks {
                lookup_after_delete: Some(refusal),
                ..Default::default()
            })
            .await;
            let (is_error, answer) = kicad.apply(&allowing(full_batch())).await;
            assert!(is_error, "{answer}");
            assert_eq!(
                kind(&answer),
                "mutation_outcome_uncertain",
                "{refusal:?}: {answer}"
            );
            assert!(answer["error"]["reason"].as_str().unwrap().contains(T2));
        }
    }

    #[tokio::test]
    async fn a_partial_create_is_dropped_and_refused() {
        let kicad = kicad_with(Quirks {
            refuse_first_via: true,
            ..Default::default()
        })
        .await;
        let (is_error, answer) = kicad.apply(&clear_batch()).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "plan_blocked");
        let reasons = answer["error"]["reasons"].as_array().unwrap();
        assert_eq!(reasons.len(), 1, "{reasons:?}");
        let reason = reasons[0].as_str().unwrap();
        assert!(
            reason.starts_with("vias[0] ") && reason.contains("ISC_INVALID_DATA"),
            "{reason}"
        );
        for (command, times) in [
            ("CreateItems", 1),
            ("EndCommit:drop", 1),
            ("EndCommit:commit", 0),
            ("DeleteItems", 0),
            // The lookup of T1, the one item KiCad did create.
            ("GetItemsById", 1),
        ] {
            assert_eq!(kicad.count(command), times, "{command}: {:?}", kicad.sent());
        }
        assert!(kicad.on_board().is_empty());
    }

    #[tokio::test]
    async fn a_partial_create_whose_items_remain_is_uncertain() {
        let kicad = kicad_with(Quirks {
            refuse_first_via: true,
            drop_keeps_items: true,
            ..Default::default()
        })
        .await;
        let (is_error, answer) = kicad.apply(&clear_batch()).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "mutation_outcome_uncertain");
        assert!(answer["error"]["reason"].as_str().unwrap().contains(T1));
    }

    #[tokio::test]
    async fn a_partial_create_whose_drop_kicad_refuses_is_uncertain() {
        let kicad = kicad_with(Quirks {
            refuse_first_via: true,
            drop_refused: true,
            ..Default::default()
        })
        .await;
        let (is_error, answer) = kicad.apply(&clear_batch()).await;
        assert!(is_error, "{answer}");
        // T1 is still staged in an open commit, where no lookup can see it.
        assert_eq!(kind(&answer), "mutation_outcome_uncertain", "{answer}");
        assert!(answer["error"]["reason"].as_str().unwrap().contains(T1));
        assert_eq!(kicad.count("EndCommit:commit"), 0);
    }

    #[tokio::test]
    async fn a_created_item_without_a_kiid_is_dropped_not_committed() {
        let kicad = kicad_with(Quirks {
            first_item_without_kiid: true,
            ..Default::default()
        })
        .await;
        let (is_error, answer) = kicad.apply(&clear_batch()).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "plan_blocked");
        assert!(
            answer["error"]["reasons"][0]
                .as_str()
                .unwrap()
                .starts_with("tracks[0]: ")
        );
        assert_eq!(kicad.count("EndCommit:drop"), 1);
        assert_eq!(kicad.count("EndCommit:commit"), 0);
        assert!(kicad.on_board().is_empty());
    }

    #[tokio::test]
    async fn an_answer_that_does_not_match_the_request_is_dropped() {
        let kicad = kicad_with(Quirks {
            one_result_short: true,
            ..Default::default()
        })
        .await;
        let (is_error, answer) = kicad.apply(&clear_batch()).await;
        assert!(is_error, "{answer}");
        assert!(answer.to_string().contains("per-item results"), "{answer}");
        assert_eq!(kicad.count("EndCommit:drop"), 1);
        assert_eq!(kicad.count("EndCommit:commit"), 0);
        assert!(kicad.on_board().is_empty());
    }

    #[tokio::test]
    async fn a_read_back_missing_an_item_is_uncertain() {
        let kicad = kicad_with(Quirks {
            omit_from_read_back: Some(V1),
            ..Default::default()
        })
        .await;
        let (is_error, answer) = kicad.apply(&clear_batch()).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "mutation_outcome_uncertain");
        let reason = answer["error"]["reason"].as_str().unwrap();
        assert!(
            reason.contains("vias[0]") && reason.contains(V1),
            "{reason}"
        );
        assert_eq!(kicad.count("DeleteItems"), 0);
    }

    #[tokio::test]
    async fn an_uncertain_arc_is_named_with_the_tool_that_finds_it() {
        let kicad = kicad_with(Quirks {
            omit_from_read_back: Some(A1),
            ..Default::default()
        })
        .await;
        let (is_error, answer) = kicad.apply(&json!({ "arcs": [a1()] })).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "mutation_outcome_uncertain");
        let reason = answer["error"]["reason"].as_str().unwrap();
        assert!(
            reason.contains("arcs[0]") && reason.contains(A1),
            "{reason}"
        );
        assert!(
            answer.to_string().contains("query_pcb_items for arcs"),
            "{answer}"
        );
    }

    #[tokio::test]
    async fn refusals_name_the_field_and_write_nothing() {
        let bad = |key: &str, index: usize, field: &str, value: Value| {
            let mut batch = full_batch();
            batch[key][index][field] = value;
            batch
        };
        let cases = [
            // The handler: a schema cannot compare drill with size.
            (bad("vias", 0, "drill", json!(0.6)), "vias[0].drill"),
            // The schema gate, before the handler.
            (bad("tracks", 0, "width", json!(0)), "tracks[0].width"),
            // The board.
            (bad("tracks", 1, "net", json!("NET_Z")), "tracks[1].net"),
            (
                bad("tracks", 0, "layer", json!("In1.Cu")),
                "tracks[0].layer",
            ),
            (json!({ "tracks": [], "vias": [] }), "tracks"),
        ];
        for (mut arguments, field) in cases {
            let kicad = kicad().await;
            arguments["dry_run"] = json!(false);
            arguments["expected_plan_revision"] = json!("sha256:any");
            let (is_error, answer) = kicad.call(arguments).await;
            assert!(is_error, "{answer}");
            assert_eq!(kind(&answer), "invalid_argument", "{field}: {answer}");
            assert_eq!(answer["error"]["field"], field, "{answer}");
            kicad.assert_untouched();
        }
    }

    #[tokio::test]
    async fn direct_calls_refuse_options_of_the_wrong_type() {
        let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(String::new());
        for (option, value) in [
            ("dry_run", json!("false")),
            ("expected_plan_revision", json!(7)),
            ("allow_copper_conflicts", json!("yes")),
            ("drc", json!("yes")),
            ("skip_creepage", json!(1)),
            ("file", json!(7)),
        ] {
            let mut arguments = clear_batch();
            arguments["board"] = json!("/boards/issue96.kicad_pcb");
            arguments[option] = value;
            let result = super::handle_apply_copper(&arguments, &ctx).await.unwrap();
            assert_eq!(
                crate::mcp::error::extract_error_kind(&result).as_deref(),
                Some("invalid_argument"),
                "{option}"
            );
            assert!(format!("{:?}", result.content).contains(option), "{option}");
        }
    }

    /// `drc` checks a dry run, and `skip_creepage` only that DRC: either asked
    /// where it would check nothing is refused before KiCad is reached.
    #[tokio::test]
    async fn drc_options_that_would_check_nothing_are_refused() {
        let kicad = kicad().await;
        let mut apply = full_batch();
        apply["dry_run"] = json!(false);
        apply["expected_plan_revision"] = json!("sha256:any");
        apply["drc"] = json!(true);
        let mut alone = full_batch();
        alone["skip_creepage"] = json!(true);
        for (arguments, field) in [(apply, "drc"), (alone, "skip_creepage")] {
            let (is_error, answer) = kicad.call(arguments).await;
            assert!(is_error, "{answer}");
            assert_eq!(kind(&answer), "invalid_argument", "{answer}");
            assert_eq!(answer["error"]["field"], field, "{answer}");
        }
        assert!(kicad.sent().is_empty(), "{:?}", kicad.sent());
        assert!(
            kicad.reports.captured().is_empty(),
            "a refusal is not reported"
        );
    }

    #[tokio::test]
    async fn a_plan_may_only_remove() {
        let kicad = kicad().await;
        let batch = json!({ "remove": [R2_TRACK, LONE_VIA] });
        let (is_error, plan) = kicad.call(batch.clone()).await;
        assert!(!is_error, "{plan}");
        assert_eq!(plan["removed_count"], 2);
        assert_eq!(
            plan["removed"][0],
            json!({
                "uuid": R2_TRACK,
                "kind": "track",
                "start": { "x": 99.175, "y": 110.0 },
                "end": { "x": 99.175, "y": 106.0 },
                "width": 0.25,
                "layer": "F.Cu",
                "net": "NET_C",
            })
        );
        kicad.assert_untouched();
        assert!(kicad.own(R2_TRACK).is_some());

        let (is_error, answer) = kicad.apply(&batch).await;
        assert!(!is_error, "{answer}");
        assert_eq!(
            kicad.changes(),
            ["BeginCommit", "DeleteItems", "EndCommit:commit"]
        );
        assert_eq!(answer["removed"], plan["removed"]);
        assert_eq!(answer["removed_count"], 2);
        assert_eq!(
            (&answer["track_count"], &answer["via_count"]),
            (&json!(0), &json!(0))
        );
        assert!(
            answer["undo"]
                .as_str()
                .unwrap()
                .contains("puts the removed ones back"),
            "{answer}"
        );
        assert!(kicad.own(R2_TRACK).is_none() && kicad.own(LONE_VIA).is_none());
        assert!(kicad.own(LONE_TRACK).is_some());
    }

    #[tokio::test]
    async fn removal_and_creation_are_one_commit_that_deletes_first() {
        let kicad = kicad().await;
        let mut batch = clear_batch();
        batch["remove"] = json!([LONE_TRACK]);
        let (is_error, answer) = kicad.apply(&batch).await;
        assert!(!is_error, "{answer}");
        assert_eq!(
            kicad.changes(),
            [
                "BeginCommit",
                "DeleteItems",
                "CreateItems",
                "EndCommit:commit"
            ]
        );
        assert_eq!(kicad.board.lock().unwrap().deleted, [[LONE_TRACK]]);
        assert_eq!(answer["tracks"][0]["uuid"], T1);
        assert_eq!(answer["removed"][0]["uuid"], LONE_TRACK);
        assert!(kicad.own(LONE_TRACK).is_none());
        assert_eq!(kicad.on_board(), BTreeSet::from([T1, V1].map(String::from)));
    }

    /// Each UUID `remove` may not hold is refused under its index, by the dry
    /// run and the apply alike.
    #[tokio::test]
    async fn an_item_that_cannot_be_removed_is_refused() {
        let kicad = kicad().await;
        kicad.edit_own(LONE_VIA, |item| {
            item.with_locked(kiapi::common::types::LockedState::LsLocked)
        });
        let footprint = recorded_pads().remove(0).0;
        let unknown = "00000000-0000-4000-8000-000000000000";
        for (uuid, reason) in [
            (unknown, "the board has no track, arc or via with the UUID"),
            (
                &footprint,
                "the board has no track, arc or via with the UUID",
            ),
            (LONE_VIA, "is locked or of unknown lock state"),
            (R2_TRACK, "repeats 0335fe60-230b-4695-95ac-698836799eeb"),
        ] {
            let mut batch = clear_batch();
            batch["remove"] = json!([R2_TRACK, uuid]);
            let mut apply = batch.clone();
            apply["dry_run"] = json!(false);
            apply["expected_plan_revision"] = json!("sha256:any");
            for arguments in [batch, apply] {
                let (is_error, answer) = kicad.call(arguments).await;
                assert!(is_error, "{answer}");
                assert_eq!(kind(&answer), "invalid_argument", "{answer}");
                assert_eq!(answer["error"]["field"], "remove[1]", "{answer}");
                assert!(
                    answer["error"]["reason"].as_str().unwrap().contains(reason),
                    "{answer}"
                );
            }
        }
        kicad.assert_untouched();
    }

    /// Faults of the board's nets and of the items to remove come in one
    /// refusal.
    #[tokio::test]
    async fn faults_of_new_and_removed_items_are_reported_together() {
        let kicad = kicad().await;
        let mut batch = clear_batch();
        batch["tracks"][0]["net"] = json!("NET_Z");
        batch["remove"] = json!(["gone"]);
        let (is_error, answer) = kicad.call(batch).await;
        assert!(is_error, "{answer}");
        let message = answer["message"].as_str().unwrap();
        assert!(
            message.contains("(2 faults): tracks[0].net: ") && message.contains("; remove[0]: "),
            "{message}"
        );
        kicad.assert_untouched();
    }

    #[tokio::test]
    async fn a_removed_item_that_changed_since_the_dry_run_makes_the_plan_stale() {
        let kicad = kicad().await;
        let mut batch = clear_batch();
        batch["remove"] = json!([LONE_TRACK]);
        let revision = kicad.plan(&batch).await;
        kicad.edit_own(LONE_TRACK, |item| {
            let Item::Track(mut track) = item else {
                panic!("a track")
            };
            track.end.as_mut().unwrap().x_nm += 1;
            Item::Track(track)
        });
        let mut whole = batch.clone();
        whole["dry_run"] = json!(false);
        whole["expected_plan_revision"] = json!(revision);
        for arguments in [whole, by_revision(&revision)] {
            let (is_error, answer) = kicad.call(arguments).await;
            assert!(is_error, "{answer}");
            assert_eq!(kind(&answer), "stale_target", "{answer}");
        }

        // Locked since, it is refused as in a dry run.
        kicad.edit_own(LONE_TRACK, |item| {
            let Item::Track(mut track) = item else {
                panic!("a track")
            };
            track.locked = kiapi::common::types::LockedState::LsLocked as i32;
            Item::Track(track)
        });
        let (is_error, answer) = kicad.call(by_revision(&revision)).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "invalid_argument", "{answer}");
        assert_eq!(answer["error"]["field"], "remove[0]");
        kicad.assert_untouched();
    }

    /// Another call's commit can come between the revision check and this
    /// commit: an item to remove that it took off its net or off the board is
    /// found inside the commit, before anything is sent. A drop KiCad refuses
    /// leaves that commit open, so the answer is not `stale_target`.
    #[tokio::test]
    async fn a_removed_item_that_changed_before_the_commit_makes_the_plan_stale() {
        let mut batch = clear_batch();
        batch["remove"] = json!([LONE_TRACK]);
        for (gone, drop_refused, expected) in [
            (false, false, "stale_target"),
            (true, false, "stale_target"),
            (false, true, "ipc_outcome_unknown"),
        ] {
            let kicad = kicad_with(Quirks {
                drop_refused,
                ..Default::default()
            })
            .await;
            let mut own = kicad.board.lock().unwrap().own.clone();
            if gone {
                own.retain(|item| kiid(item) != LONE_TRACK);
            } else {
                let item = own.iter_mut().find(|item| kiid(item) == LONE_TRACK);
                let item = item.unwrap();
                *item = routed(item).with_net(None).pack();
            }
            kicad.board.lock().unwrap().own_at_begin = Some(own.clone());
            let (is_error, answer) = kicad.apply(&batch).await;
            assert!(is_error, "{answer}");
            assert_eq!(kind(&answer), expected, "{answer}");
            assert_eq!(kicad.changes(), ["BeginCommit", "EndCommit:drop"]);
            assert_eq!(kicad.board.lock().unwrap().own, own);
        }
    }

    /// A read inside the commit that gets no usable reply sends no deletion: the
    /// commit is dropped, not left open.
    #[tokio::test]
    async fn a_lost_read_inside_the_commit_drops_it() {
        let kicad = kicad_with(Quirks {
            lose_lookup_in_commit: true,
            ..Default::default()
        })
        .await;
        let mut batch = clear_batch();
        batch["remove"] = json!([LONE_TRACK]);
        let (is_error, answer) = kicad.apply(&batch).await;
        assert!(is_error, "{answer}");
        assert!(
            answer
                .to_string()
                .contains("a read before the change got no usable reply"),
            "{answer}"
        );
        assert_eq!(kicad.changes(), ["BeginCommit", "EndCommit:drop"]);
        assert!(kicad.own(LONE_TRACK).is_some());
    }

    fn track_at(start: (f64, f64), end: (f64, f64)) -> Value {
        json!({
            "net": "NET_C", "layer": "F.Cu",
            "start": { "x": start.0, "y": start.1 }, "end": { "x": end.0, "y": end.1 },
        })
    }

    fn via_at(at: (f64, f64)) -> Value {
        json!({ "net": "NET_C", "position": { "x": at.0, "y": at.1 } })
    }

    /// The place of [`LONE_TRACK`] from its end to its start, and of
    /// [`LONE_VIA`].
    fn lone_places() -> [Value; 2] {
        [
            track_at((128.0, 100.0), (125.0, 100.0)),
            via_at((120.0, 100.0)),
        ]
    }

    /// Another item where the board's own `id` lies.
    fn twin(kicad: &Kicad, id: &str) -> prost_types::Any {
        let Item::Track(mut track) = routed(&kicad.own(id).unwrap()) else {
            panic!("a track");
        };
        track.id = Some(kiapi::common::types::Kiid {
            value: TWIN.to_string(),
        });
        Item::Track(track).pack()
    }

    const TWIN: &str = "00000000-0000-4000-8000-0000000000aa";

    /// A track, an arc and a via named by their places, a track's and an arc's
    /// ends in either order, are the items named by their UUIDs, with the same
    /// plan and revision. A place on no net gives its net as "".
    #[tokio::test]
    async fn an_item_to_remove_can_be_named_by_its_place() {
        let kicad = kicad().await;
        kicad.board.lock().unwrap().own.push(held_arcs().remove(0));
        kicad.edit_own(LONE_VIA, |item| item.with_net(None));
        let [track, mut via] = lone_places();
        via["net"] = json!("");
        let arc = json!({
            "net": a1()["net"], "layer": a1()["layer"], "start": a1()["end"], "end": a1()["start"],
        });
        let mut by_uuid = clear_batch();
        by_uuid["remove"] = json!([LONE_TRACK, A1, LONE_VIA]);
        let mut by_place = clear_batch();
        by_place["remove"] = json!([track, arc, via]);
        let (is_error, planned) = kicad.call(by_uuid).await;
        assert!(!is_error, "{planned}");
        assert_eq!(planned["removed_count"], 3);
        assert_eq!(kicad.call(by_place.clone()).await, (false, planned.clone()));

        let (is_error, applied) = kicad.apply(&by_place).await;
        assert!(!is_error, "{applied}");
        assert_eq!(applied["plan_revision"], planned["plan_revision"]);
        assert_eq!(
            kicad.board.lock().unwrap().deleted,
            [[LONE_TRACK, A1, LONE_VIA]]
        );
        assert!(kicad.own(LONE_TRACK).is_none() && kicad.own(LONE_VIA).is_none());
    }

    /// Each end, and a via's position, may be 0.001 mm from where it was given.
    #[tokio::test]
    async fn a_place_fits_within_a_thousandth_of_a_millimetre() {
        let kicad = kicad().await;
        for ((x, y), fits) in [
            ((0.0009, 0.0), true),
            ((0.0, -0.0009), true),
            ((0.0011, 0.0), false),
            ((0.0, -0.0011), false),
            ((0.0009, 0.0009), false),
        ] {
            for place in [
                track_at((125.0 + x, 100.0 + y), (128.0, 100.0)),
                track_at((125.0, 100.0), (128.0 + x, 100.0 + y)),
                track_at((128.0, 100.0), (125.0 + x, 100.0 + y)),
                via_at((120.0 + x, 100.0 + y)),
            ] {
                let (is_error, answer) = kicad.call(json!({ "remove": [place] })).await;
                assert_eq!(is_error, !fits, "{place}: {answer}");
                if !fits {
                    assert_eq!(answer["error"]["field"], "remove[0]", "{answer}");
                    let reason = answer["error"]["reason"].as_str().unwrap();
                    assert!(reason.starts_with("fits 0 "), "{reason}");
                }
            }
        }
        kicad.assert_untouched();
    }

    /// A place that names no single item to remove is refused under its path.
    #[tokio::test]
    async fn a_place_that_does_not_name_one_item_is_refused() {
        let kicad = kicad().await;
        let with = |mut place: Value, key: &str, value: Value| {
            place[key] = value;
            place
        };
        let without = |mut place: Value, key: &str| {
            place.as_object_mut().unwrap().remove(key);
            place
        };
        let [track, via] = lone_places();
        let turned = track_at((125.0, 100.0), (128.0, 100.0));
        let repeats = format!("repeats {LONE_TRACK}");
        for (first, second, field, reason) in [
            (
                json!(LONE_VIA),
                with(track.clone(), "net", json!("NET_A")),
                "",
                "fits 0 tracks",
            ),
            (
                json!(LONE_VIA),
                with(track.clone(), "layer", json!("B.Cu")),
                "",
                "fits 0 tracks",
            ),
            (
                track.clone(),
                with(via.clone(), "net", json!("NET_A")),
                "",
                "fits 0 vias",
            ),
            (json!(LONE_TRACK), track.clone(), "", &repeats),
            (track.clone(), json!(LONE_TRACK), "", &repeats),
            (track.clone(), turned, "", &repeats),
            (
                json!(LONE_TRACK),
                with(via.clone(), "layer", json!("F.Cu")),
                ".layer",
                "a via",
            ),
            (
                json!(LONE_VIA),
                with(track.clone(), "net", json!("NET_Z")),
                ".net",
                "the board has no net 'NET_Z'",
            ),
            (
                json!(LONE_VIA),
                without(track.clone(), "end"),
                ".end",
                "must be a point",
            ),
            (
                json!(LONE_VIA),
                without(track.clone(), "layer"),
                ".layer",
                "must be a layer",
            ),
        ] {
            let remove = json!([first, second]);
            let (is_error, answer) = kicad.call(json!({ "remove": remove })).await;
            assert!(is_error, "{remove}: {answer}");
            assert_eq!(kind(&answer), "invalid_argument", "{answer}");
            assert_eq!(
                answer["error"]["field"],
                format!("remove[1]{field}"),
                "{answer}"
            );
            let given = answer["error"]["reason"].as_str().unwrap();
            assert!(given.contains(reason), "{remove}: {given}");
        }

        kicad.edit_own(LONE_VIA, |item| {
            item.with_locked(kiapi::common::types::LockedState::LsLocked)
        });
        let second = twin(&kicad, LONE_TRACK);
        kicad.board.lock().unwrap().own.push(second);
        let (is_error, answer) = kicad.call(json!({ "remove": [track, via] })).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "ambiguous_target", "{answer}");
        assert_eq!(answer["error"]["target"], "remove[0]");
        let candidates = &answer["error"]["candidates"];
        assert_eq!(*candidates, json!([LONE_TRACK, TWIN]));
        let (is_error, chosen) = kicad.call(json!({ "remove": [candidates[1]] })).await;
        assert!(!is_error, "{chosen}");
        assert_eq!(chosen["removed"][0]["uuid"], TWIN);
        let message = answer["message"].as_str().unwrap();
        for part in [
            &format!("remove[0]: fits 2 tracks or arcs of the board: {LONE_TRACK}, {TWIN}"),
            &format!("remove[1]: the via {LONE_VIA} is locked"),
        ] {
            assert!(message.contains(part), "{message}");
        }
        kicad.assert_untouched();
    }

    /// The apply looks the place up again. It takes the item the dry run found
    /// or none: not when that is gone, when a second one lies there, or when
    /// another lies there in its stead.
    #[tokio::test]
    async fn a_place_is_looked_up_again_at_the_apply() {
        for (gone, second, code) in [
            (true, false, "invalid_argument"),
            (false, true, "ambiguous_target"),
            (true, true, "stale_target"),
        ] {
            let kicad = kicad().await;
            let batch = json!({ "remove": [lone_places()[0]] });
            let revision = kicad.plan(&batch).await;
            let other = twin(&kicad, LONE_TRACK);
            {
                let mut board = kicad.board.lock().unwrap();
                board.own.retain(|item| !gone || kiid(item) != LONE_TRACK);
                board.own.extend(second.then_some(other));
            }
            let mut again = by_revision(&revision);
            again["remove"] = batch["remove"].clone();
            for apply in [by_revision(&revision), again] {
                let (is_error, answer) = kicad.call(apply).await;
                assert!(is_error, "{answer}");
                assert_eq!(kind(&answer), code, "{answer}");
            }
            kicad.assert_untouched();
        }
    }

    /// When a second item comes to lie at a place, a new dry run by UUID has the
    /// revision of the one by place, and an apply by revision takes the new one.
    #[tokio::test]
    async fn an_apply_by_revision_takes_the_latest_dry_run() {
        let kicad = kicad().await;
        let by_place = kicad.plan(&json!({ "remove": [lone_places()[0]] })).await;
        let other = twin(&kicad, LONE_TRACK);
        kicad.board.lock().unwrap().own.push(other);
        let by_uuid = kicad.plan(&json!({ "remove": [LONE_TRACK] })).await;
        assert_eq!(by_uuid, by_place);
        let (is_error, answer) = kicad.call(by_revision(&by_uuid)).await;
        assert!(!is_error, "{answer}");
        assert!(kicad.own(LONE_TRACK).is_none() && kicad.own(TWIN).is_some());
    }

    /// A place is not looked up among items KiCad does not answer with, or
    /// answers without their place.
    #[tokio::test]
    async fn a_place_that_cannot_be_looked_up_fails_the_call() {
        let kicad = kicad().await;
        let batch = json!({ "remove": [lone_places()[0]] });
        kicad.board.lock().unwrap().busy_item_reads = true;
        let (is_error, answer) = kicad.call(batch.clone()).await;
        assert!(is_error, "{answer}");
        assert_eq!(answer["recovery"]["evidence"]["status"], "AS_BUSY");

        kicad.board.lock().unwrap().busy_item_reads = false;
        kicad.edit_own(LONE_TRACK, |item| {
            let Item::Track(mut track) = item else {
                panic!("a track")
            };
            track.end = None;
            Item::Track(track)
        });
        let (is_error, answer) = kicad.call(batch).await;
        assert!(is_error, "{answer}");
        assert!(
            answer.to_string().contains("without its UUID or its place"),
            "{answer}"
        );
        kicad.assert_untouched();
    }

    #[tokio::test]
    async fn new_copper_may_lie_where_removed_copper_lay() {
        let kicad = kicad().await;
        kicad.board.lock().unwrap().own.push(held_arcs().remove(0));
        // NET_D tracks across the board's NET_C track, via and arc.
        let across = [(126.5, 98.0), (120.0, 98.0), (155.0, 88.0)].map(|(x, y)| {
            let mut track = t1();
            track["start"] = json!({ "x": x, "y": y });
            track["end"] = json!({ "x": x, "y": y + 4.0 });
            track
        });
        let mut batch = json!({ "tracks": across });
        let (_, answer) = kicad.call(batch.clone()).await;
        let conflicts = answer["copper_check"]["conflicts"].as_array().unwrap();
        let touched: Vec<&Value> = conflicts.iter().map(|c| &c["item_uuid"]).collect();
        assert_eq!(touched, [LONE_TRACK, LONE_VIA, A1], "{answer:#}");

        batch["remove"] = json!([LONE_TRACK, LONE_VIA, A1]);
        let (is_error, answer) = kicad.call(batch).await;
        assert!(!is_error, "{answer}");
        assert_eq!(answer["removed"][2]["kind"], "arc", "{answer:#}");
        let check = &answer["copper_check"];
        assert_eq!(check["status"], "clear", "{answer:#}");
        assert_eq!(check["coverage"]["track_count"], 2, "{answer:#}");
        assert_eq!(check["coverage"]["via_count"], 1, "{answer:#}");
        assert_eq!(check["coverage"]["arc_count"], 0, "{answer:#}");
    }

    /// A commit whose publish KiCad does not confirm may have taken items off:
    /// the answer names them, and the new ones. Without a removal sent, the
    /// lost reply stays what it is.
    #[tokio::test]
    async fn a_removal_whose_commit_is_not_confirmed_is_uncertain() {
        let publish_lost = Quirks {
            lose_publish_reply: true,
            ..Default::default()
        };
        let mut batch = clear_batch();
        batch["remove"] = json!([LONE_TRACK]);
        let kicad = kicad_with(publish_lost).await;
        let (is_error, answer) = kicad.apply(&batch).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "mutation_outcome_uncertain", "{answer}");
        let reason = answer["error"]["reason"].as_str().unwrap();
        for kiid in [T1, V1, LONE_TRACK] {
            assert!(reason.contains(kiid), "{kiid} missing from {reason}");
        }
        assert!(!reason.contains("not known"), "{reason}");
        let message = answer["message"].as_str().unwrap();
        for part in ["'Apply copper'", "Undo no other edit for it"] {
            assert!(message.contains(part), "{part} missing from {message}");
        }

        // The open commit may hold new items KiCad never named.
        let create_lost = Quirks {
            lose_create_reply: true,
            drop_refused: true,
            ..Default::default()
        };
        let (is_error, answer) = kicad_with(create_lost).await.apply(&batch).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "mutation_outcome_uncertain", "{answer}");
        let reason = answer["error"]["reason"].as_str().unwrap();
        assert!(
            reason.contains("UUIDs of its new items are not known") && reason.contains(LONE_TRACK),
            "{reason}"
        );

        let begin_lost = Quirks {
            lose_begin_reply: true,
            ..Default::default()
        };
        for (quirks, batch) in [(publish_lost, clear_batch()), (begin_lost, batch)] {
            let kicad = kicad_with(quirks).await;
            let (is_error, answer) = kicad.apply(&batch).await;
            assert!(is_error, "{answer}");
            assert_eq!(kind(&answer), "ipc_outcome_unknown", "{answer}");
        }
    }

    /// A via a KiCad 11 stitching area generated is not removed, since KiCad
    /// would make it again (#1897).
    #[tokio::test]
    async fn a_via_a_stitching_area_generated_is_not_removed() {
        use crate::tools::pcb_routing_items::tests::{STITCHING_AREA, stitching_area};
        let kicad = kicad().await;
        {
            let mut board = kicad.board.lock().unwrap();
            let body = BOARD_TEXT.trim_end().strip_suffix(')').unwrap();
            board.text = Some(format!("{body}{})\n", stitching_area(&[LONE_VIA])));
            board.kicad_11 = true;
        }
        let (is_error, answer) = kicad.call(json!({ "remove": [LONE_VIA] })).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "plan_blocked", "{answer}");
        assert!(answer.to_string().contains(STITCHING_AREA), "{answer}");
        // A track of the same board still goes.
        kicad.plan(&json!({ "remove": [LONE_TRACK] })).await;
    }

    /// When KiCad stores T2 and V2 on other nets, the second commit takes the
    /// batch off and creates the removed items from KiCad's own messages of
    /// them.
    #[tokio::test]
    async fn a_batch_removed_again_puts_the_removed_items_back() {
        let kicad = kicad().await;
        let before = [LONE_TRACK, LONE_VIA].map(|id| kicad.own(id).unwrap());
        let mut batch = allowing(full_batch());
        batch["remove"] = json!([LONE_TRACK, LONE_VIA]);
        let (is_error, answer) = kicad.apply(&batch).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "plan_blocked", "{answer}");
        assert_eq!(
            kicad.changes(),
            [
                "BeginCommit",
                "DeleteItems",
                "CreateItems",
                "EndCommit:commit",
                "BeginCommit",
                "DeleteItems",
                "CreateItems",
                "EndCommit:commit",
            ]
        );
        let message = answer["message"].as_str().unwrap();
        assert!(
            message.contains("which put the 2 item(s) it had removed back")
                && message.contains("outside any group it was in"),
            "{message}"
        );
        assert_eq!(kicad.board.lock().unwrap().created[1].items, before);
        assert_eq!(
            [LONE_TRACK, LONE_VIA].map(|id| kicad.own(id).unwrap()),
            before
        );
        assert!(kicad.on_board().is_empty());
    }

    /// #2077: KiCad 11's message of a post-machined via does not decode as it
    /// is, so the via is put back from the message before it was made to.
    #[tokio::test]
    async fn a_removed_post_machined_via_is_put_back_with_its_dimensions() {
        use crate::tools::pcb_board::board_mock::{post_machined, post_machining};
        let kicad = kicad().await;
        kicad.edit_own_message(LONE_VIA, post_machined);
        let machined = post_machining(&kicad.own(LONE_VIA).unwrap());
        let mut batch = allowing(full_batch());
        batch["remove"] = json!([LONE_VIA]);
        let (is_error, answer) = kicad.apply(&batch).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "plan_blocked", "{answer}");
        let created = kicad.board.lock().unwrap().created[1].items.clone();
        assert_eq!(created.len(), 1);
        assert_eq!(post_machining(&created[0]), machined);
        assert_eq!(post_machining(&kicad.own(LONE_VIA).unwrap()), machined);
    }

    /// #2077: the plan revision covers the dimensions too.
    #[tokio::test]
    async fn a_via_post_machined_otherwise_since_the_dry_run_makes_the_plan_stale() {
        use crate::tools::pcb_board::board_mock::post_machined;
        let kicad = kicad().await;
        kicad.edit_own_message(LONE_VIA, post_machined);
        let mut batch = clear_batch();
        batch["remove"] = json!([LONE_VIA]);
        let revision = kicad.plan(&batch).await;
        // The counterbore's 1.6 mm become 1.7 mm, a varint as long.
        kicad.edit_own_message(LONE_VIA, |via| {
            let varint = |nm: u64| {
                let mut bytes = Vec::new();
                prost::encoding::encode_varint(nm, &mut bytes);
                bytes
            };
            let (old, new) = (varint(1_600_000), varint(1_700_000));
            let mut via = via.clone();
            let at = via.value.windows(old.len()).position(|held| held == old);
            let at = at.expect("the counterbore's size");
            via.value[at..at + old.len()].copy_from_slice(&new);
            via
        });
        let (is_error, answer) = kicad.call(by_revision(&revision)).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "stale_target", "{answer}");
        kicad.assert_untouched();
    }

    /// Unless a lookup finds the removed items again as they were, the outcome
    /// is uncertain: KiCad refuses to create them, so that the batch stays too,
    /// or says it did and holds none, another, or one whose text on the board
    /// differs.
    #[tokio::test]
    async fn removed_items_not_found_again_are_uncertain_with_their_kiids() {
        const NOT_THERE: &str =
            "still finds 0 of its 4 items, and 1 item(s) it was to remove are not there";
        for (quirks, held, reason_text) in [
            (
                Quirks {
                    refuse_put_back: true,
                    ..Default::default()
                },
                4,
                "could not be confirmed",
            ),
            (
                Quirks {
                    lose_put_back: true,
                    ..Default::default()
                },
                0,
                NOT_THERE,
            ),
            (
                Quirks {
                    change_put_back: true,
                    ..Default::default()
                },
                0,
                NOT_THERE,
            ),
            (
                Quirks {
                    put_back_loses_mask: true,
                    ..Default::default()
                },
                0,
                NOT_THERE,
            ),
        ] {
            let kicad = kicad_with(quirks).await;
            let mut batch = allowing(full_batch());
            batch["remove"] = json!([LONE_TRACK]);
            let (is_error, answer) = kicad.apply(&batch).await;
            assert!(is_error, "{answer}");
            assert_eq!(kind(&answer), "mutation_outcome_uncertain", "{answer}");
            let reason = answer["error"]["reason"].as_str().unwrap();
            assert!(
                reason.contains(reason_text) && reason.contains(LONE_TRACK),
                "{reason}"
            );
            assert_eq!(kicad.on_board().len(), held);
        }
    }

    /// The read-back after the commit: a removed item it still finds, or a
    /// lookup that fails, leaves the outcome uncertain.
    #[tokio::test]
    async fn a_removal_the_read_back_does_not_confirm_is_uncertain() {
        for (quirks, reason_text) in [
            (
                Quirks {
                    delete_keeps_items: true,
                    ..Default::default()
                },
                "which this call removed, is still on the board",
            ),
            (
                Quirks {
                    lookup_after_delete: Some((ApiStatusCode::AsBusy, "KiCad is busy")),
                    ..Default::default()
                },
                "could not be read back",
            ),
        ] {
            let kicad = kicad_with(quirks).await;
            let mut batch = clear_batch();
            batch["remove"] = json!([LONE_TRACK]);
            let (is_error, answer) = kicad.apply(&batch).await;
            assert!(is_error, "{answer}");
            assert_eq!(kind(&answer), "mutation_outcome_uncertain", "{answer}");
            let reason = answer["error"]["reason"].as_str().unwrap();
            assert!(reason.contains(reason_text), "{reason}");
            for kiid in [T1, V1, LONE_TRACK] {
                assert!(reason.contains(kiid), "{kiid} missing from {reason}");
            }
        }
    }

    /// A partial create with a removal: the dropped commit is confirmed only
    /// when the item to remove is still there.
    #[tokio::test]
    async fn a_dropped_batch_leaves_the_removed_items_or_is_uncertain() {
        let refused = Quirks {
            refuse_first_via: true,
            ..Default::default()
        };
        let mut batch = clear_batch();
        batch["remove"] = json!([LONE_TRACK]);

        let kicad = kicad_with(refused).await;
        let before = kicad.own(LONE_TRACK);
        let (is_error, answer) = kicad.apply(&batch).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "plan_blocked", "{answer}");
        assert!(
            answer["message"]
                .as_str()
                .unwrap()
                .contains("all 1 item(s) it was to remove as they were"),
            "{answer}"
        );
        assert_eq!(kicad.own(LONE_TRACK), before);

        for quirks in [
            Quirks {
                drop_keeps_items: true,
                ..refused
            },
            Quirks {
                drop_refused: true,
                ..refused
            },
            Quirks {
                lookup_after_delete: Some((ApiStatusCode::AsBusy, "KiCad is busy")),
                ..refused
            },
        ] {
            let kicad = kicad_with(quirks).await;
            let (is_error, answer) = kicad.apply(&batch).await;
            assert!(is_error, "{answer}");
            assert_eq!(kind(&answer), "mutation_outcome_uncertain", "{answer}");
            let reason = answer["error"]["reason"].as_str().unwrap();
            assert!(
                reason.contains(T1) && reason.contains(LONE_TRACK),
                "{reason}"
            );
        }
    }

    #[tokio::test]
    async fn a_removal_kicad_refuses_drops_the_commit_before_anything_is_created() {
        let kicad = kicad_with(Quirks {
            delete_refused: true,
            ..Default::default()
        })
        .await;
        let mut batch = clear_batch();
        batch["remove"] = json!([LONE_TRACK]);
        let (is_error, answer) = kicad.apply(&batch).await;
        assert!(is_error, "{answer}");
        assert!(answer.to_string().contains("IDS_IMMUTABLE"), "{answer}");
        assert_eq!(
            kicad.changes(),
            ["BeginCommit", "DeleteItems", "EndCommit:drop"]
        );
        assert!(kicad.own(LONE_TRACK).is_some());
    }

    /// The copy the DRC checks has the plan's removals too.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dry_run_with_drc_checks_a_copy_without_the_removed_items() {
        let seen = tempfile::tempdir().unwrap();
        let kicad = kicad_checking_with(&recording_kicad_cli(seen.path())).await;
        let batch = json!({ "remove": [LONE_TRACK, LONE_VIA], "drc": true });
        let (is_error, answer) = kicad.call(batch).await;
        assert!(!is_error, "{answer}");
        let copy = std::fs::read_to_string(seen.path().join("board")).unwrap();
        for (uuid, kept) in [(LONE_TRACK, false), (LONE_VIA, false), (R2_TRACK, true)] {
            assert!(BOARD_TEXT.contains(uuid));
            assert_eq!(copy.contains(uuid), kept, "{uuid}");
        }
        assert!(kicad.changes().is_empty(), "{:?}", kicad.sent());
    }

    /// The full batch and T3, a NET_D track along R1's pads 0.1 mm from their
    /// copper, touching none, with `drc`.
    #[cfg(unix)]
    fn checked_batch() -> Value {
        let mut batch = full_batch();
        batch["tracks"].as_array_mut().unwrap().push(json!({
            "start": { "x": 106, "y": 95.7 }, "end": { "x": 114, "y": 95.7 },
            "width": 0.25, "layer": "F.Cu", "net": "NET_D"
        }));
        batch["drc"] = json!(true);
        batch
    }

    /// That batch as the copy holds it: each item a line as KiCad 10.0.8
    /// writes it back, T2 and V2 on the nets it moves them to.
    #[cfg(unix)]
    const PLANNED_LINES: &str = "\
        \t(segment (start 130 90) (end 135 90) (width 0.25) (layer \"F.Cu\") (net \"NET_D\") (uuid \"ef30b2e2-bce5-4790-a3bd-a7a3fbd49b1d\"))\n\
        \t(segment (start 95 110) (end 99.175 110) (width 0.25) (layer \"F.Cu\") (net \"NET_D\") (uuid \"d1e170f6-b422-47c0-8ce6-b93da98b577a\"))\n\
        \t(segment (start 106 95.7) (end 114 95.7) (width 0.25) (layer \"F.Cu\") (net \"NET_D\") (uuid \"902f4b35-1c39-4403-b0cb-0d1df6fc1ee0\"))\n\
        \t(via (at 135 90) (size 0.6) (drill 0.3) (layers \"F.Cu\" \"B.Cu\") (net \"NET_D\") (uuid \"42ec32d3-901f-41be-9479-c1c9d36b8bf8\"))\n\
        \t(via (at 109.175 95) (size 0.6) (drill 0.3) (layers \"F.Cu\" \"B.Cu\") (net \"NET_D\") (uuid \"7de099fb-3753-4917-a9e9-ee98a48919fe\"))\n";

    /// A kicad-cli that keeps in `seen` the arguments it was given, the board
    /// it checks and the rules beside it, and answers the recorded report.
    /// Given the board as it is, it keeps the first two as `before-args` and
    /// `before-rules` and answers `before.json`, which misses no connection
    /// unless a test writes another.
    #[cfg(unix)]
    fn recording_kicad_cli(seen: &std::path::Path) -> std::path::PathBuf {
        std::fs::write(seen.join("report.json"), PLANNED_DRC).unwrap();
        std::fs::write(seen.join("original"), BOARD_TEXT).unwrap();
        std::fs::write(seen.join("before.json"), missing(&[])).unwrap();
        crate::tools::cli::test_support::write_script(
            seen,
            "kicad-cli",
            &format!(
                "#!/bin/sh\n\
                 prev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 if cmp -s \"$last\" '{seen}/original'; then\n\
                 printf '%s\\n' \"$@\" > '{seen}/before-args'\n\
                 cp \"${{last%.kicad_pcb}}.kicad_dru\" '{seen}/before-rules' 2>/dev/null\n\
                 cp '{seen}/before.json' \"$out\"\nexit $?\nfi\n\
                 printf '%s\\n' \"$@\" > '{seen}/args'\n\
                 cp \"$last\" '{seen}/board'\n\
                 cp \"${{last%.kicad_pcb}}.kicad_dru\" '{seen}/rules' 2>/dev/null\n\
                 cp '{seen}/report.json' \"$out\"\nexit 0\n",
                seen = seen.display()
            ),
            "@exit /b 1\r\n",
        )
    }

    /// A report with one missing connection for each net given.
    #[cfg(unix)]
    fn missing(nets: &[&str]) -> String {
        let gaps: Vec<Value> = nets
            .iter()
            .map(|net| {
                json!({
                    "severity": "error", "type": "unconnected_items",
                    "description": "Missing connection between items",
                    "items": [
                        { "description": format!("Pad 1 [{net}] of R1 on F.Cu") },
                        { "description": format!("Via [{net}] on F.Cu - B.Cu") },
                    ]
                })
            })
            .collect();
        json!({ "violations": [], "unconnected_items": gaps, "ignored_checks": [] }).to_string()
    }

    /// The dry run compares KiCad's DRC of the board as it is with the copy's,
    /// under the same rules. A net of the plan is in `open_nets` alone. The first
    /// DRC failing by itself fails the dry run.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dry_run_with_drc_names_the_nets_the_plan_opens() {
        let seen = tempfile::tempdir().unwrap();
        let file = |name: &str| seen.path().join(name);
        let kicad = kicad_checking_with(&recording_kicad_cli(seen.path())).await;
        std::fs::write(
            kicad.board_path.with_extension("kicad_dru"),
            "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n",
        )
        .unwrap();
        let via = v1();
        let v1_net = via["net"].as_str().unwrap();
        assert_ne!(v1_net, "NET_A");
        std::fs::write(file("before.json"), missing(&["NET_A", "NET_B"])).unwrap();
        let after = missing(&["NET_A", "NET_A", "NET_B", v1_net]);
        std::fs::write(file("report.json"), after).unwrap();
        let batch = json!({ "vias": [v1()], "drc": true });
        let (is_error, answer) = kicad.call(batch.clone()).await;
        assert!(!is_error, "{answer}");
        let drc = &answer["drc"];
        assert_eq!(
            drc["nets_opened"],
            json!([{
                "net": "NET_A", "unconnected_count_before": 1, "unconnected_count_after": 2
            }]),
            "{drc:#}"
        );
        assert_eq!(drc["nets_opened_complete"], true, "{drc:#}");
        assert_eq!(drc["nets_opened_diagnostic"], Value::Null, "{drc:#}");
        assert_eq!(
            drc["open_nets"],
            json!([{ "net": v1_net, "unconnected_count": 1 }]),
            "{drc:#}"
        );
        let read = |name: &str| std::fs::read_to_string(file(name)).unwrap();
        assert_eq!(read("before-rules"), read("rules"));
        for argument in ["--refill-zones", "--severity-all"] {
            assert!(read("before-args").lines().any(|given| given == argument));
        }

        std::fs::remove_file(file("before.json")).unwrap();
        let (is_error, answer) = kicad.call(batch).await;
        assert!(is_error, "{answer}");
        let message = answer["message"].as_str().unwrap();
        assert!(
            message.contains("DRC of the board's copy could not run"),
            "{message}"
        );
    }

    /// Each finding a `drc` block lists: its rule, severity and the labels of
    /// its planned items.
    #[cfg(unix)]
    fn listed(drc: &Value) -> Value {
        drc["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|finding| {
                let planned: Vec<&Value> = finding["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|item| item.get("planned"))
                    .collect();
                json!([finding["rule"], finding["severity"], planned])
            })
            .collect()
    }

    /// The recorded report's findings of the planned items, worst first.
    #[cfg(unix)]
    fn checked_batch_findings() -> Value {
        json!([
            ["clearance", "error", ["tracks[2]"]],
            ["unconnected_items", "error", ["tracks[2]"]],
            ["unconnected_items", "error", ["tracks[0]", "tracks[2]"]],
            ["track_dangling", "warning", ["tracks[0]"]],
            ["track_dangling", "warning", ["tracks[1]"]],
            ["track_dangling", "warning", ["tracks[2]"]],
            ["via_dangling", "warning", ["vias[0]"]],
            ["via_dangling", "warning", ["vias[1]"]],
        ])
    }

    /// The copy is KiCad's text of the board with each planned item added;
    /// kicad-cli checks it with the zones refilled and no parity test, and
    /// each finding that names a planned item is listed, none of the board's
    /// own: T3's clearance to R1 pad 1, which the copper check passes.
    /// Nothing reaches the board but the reads.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dry_run_with_drc_checks_a_copy_with_the_plan_added() {
        let seen = tempfile::tempdir().unwrap();
        let kicad = kicad_checking_with(&recording_kicad_cli(seen.path())).await;
        let (is_error, answer) = kicad.call(checked_batch()).await;
        assert!(!is_error, "{answer}");
        assert_eq!(answer["copper_check"], full_batch_check(), "{answer:#}");
        let drc = &answer["drc"];
        assert_eq!(listed(drc), checked_batch_findings(), "{drc:#}");
        assert_eq!(
            drc["findings"][0]["items"][0]["description"], "Pad 1 [NET_A] of R1 on F.Cu",
            "{drc:#}"
        );
        // KiCad checks T2 on the net of the pad it ends on. A planned item is
        // named by its label, not by the UUID it has on the copy alone.
        let t2 = &drc["findings"][4]["items"][0];
        assert_eq!(
            t2["description"], "Track [NET_C] on F.Cu, length 4.1750 mm",
            "{drc:#}"
        );
        assert_eq!(t2["planned"], "tracks[1]", "{drc:#}");
        assert!(t2.get("uuid").is_none(), "{drc:#}");
        assert_eq!(
            drc["findings"][0]["items"][0]["uuid"], "868530b1-e4d1-41a1-9f30-416b9442cd39",
            "the board's own pad keeps its UUID: {drc:#}"
        );
        for (key, value) in [
            ("finding_count", json!(8)),
            ("shown", json!(8)),
            ("truncated", json!(false)),
            ("rules_at_kicad_limit", json!({})),
            ("zones_refilled", json!(true)),
            ("project_rules_applied", json!(true)),
            ("creepage_skipped", json!(false)),
            (
                "open_nets",
                json!([{ "net": "NET_D", "unconnected_count": 2 }]),
            ),
            ("open_nets_complete", json!(true)),
            ("open_nets_diagnostic", Value::Null),
        ] {
            assert_eq!(drc[key], value, "{key}: {drc:#}");
        }
        let copy = std::fs::read_to_string(seen.path().join("board")).unwrap();
        let kept = BOARD_TEXT.trim_end().strip_suffix(')').unwrap();
        assert_eq!(copy, format!("{kept}{PLANNED_LINES})\n"));
        let args = std::fs::read_to_string(seen.path().join("args")).unwrap();
        assert!(args.lines().any(|arg| arg == "--refill-zones"), "{args}");
        // A missing connection the project excludes is left out without it.
        assert!(args.lines().any(|arg| arg == "--severity-all"), "{args}");
        assert!(
            !args.lines().any(|arg| arg == "--schematic-parity"),
            "{args}"
        );
        assert_eq!(kicad.count("SaveDocumentToString"), 1, "{:?}", kicad.sent());
        for command in ["BeginCommit", "CreateItems", "DeleteItems"] {
            assert_eq!(kicad.count(command), 0, "{:?}", kicad.sent());
        }
        assert!(kicad.on_board().is_empty());
    }

    /// The `drc` block of a dry run of `batch` whose kicad-cli answers `report`.
    #[cfg(unix)]
    async fn drc_answering(batch: Value, report: &str) -> Value {
        let seen = tempfile::tempdir().unwrap();
        let cli = recording_kicad_cli(seen.path());
        std::fs::write(seen.path().join("report.json"), report).unwrap();
        let kicad = kicad_checking_with(&cli).await;
        let (is_error, mut answer) = kicad.call(batch).await;
        assert!(!is_error, "{answer}");
        answer["drc"].take()
    }

    /// A gap between two of the board's own items names no planned item, so no
    /// finding of the plan shows it, but the plan's net is still open.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_gap_between_the_boards_own_items_leaves_the_plans_net_open() {
        // On the stub the board already has, so it closes neither NET_C gap.
        let mut batch = checked_batch();
        batch["tracks"].as_array_mut().unwrap().push(json!({
            "start": { "x": 125, "y": 100 }, "end": { "x": 128, "y": 100 },
            "width": 0.25, "layer": "F.Cu", "net": "NET_C"
        }));
        let drc = drc_answering(batch, PLANNED_DRC).await;
        assert_eq!(listed(&drc), checked_batch_findings(), "{drc:#}");
        assert_eq!(
            drc["open_nets"],
            json!([
                { "net": "NET_C", "unconnected_count": 2 },
                { "net": "NET_D", "unconnected_count": 2 },
            ]),
            "{drc:#}"
        );
        assert_eq!(drc["open_nets_complete"], true, "{drc:#}");
    }

    /// A net the plan has only an arc on is one of the plan's nets.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_net_with_only_a_planned_arc_is_listed_as_open() {
        let mut batch = checked_batch();
        batch["arcs"] = json!([{
            "start": { "x": 125, "y": 100 }, "mid": { "x": 126.5, "y": 100.5 },
            "end": { "x": 128, "y": 100 }, "width": 0.25, "layer": "F.Cu", "net": "NET_C"
        }]);
        let drc = drc_answering(batch, PLANNED_DRC).await;
        assert_eq!(
            drc["open_nets"],
            json!([
                { "net": "NET_C", "unconnected_count": 2 },
                { "net": "NET_D", "unconnected_count": 2 },
            ]),
            "{drc:#}"
        );
    }

    /// A net the plan only takes copper off is one of the plan's nets.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_net_with_only_a_removed_item_is_listed_as_open() {
        let batch = json!({ "remove": [LONE_TRACK], "drc": true });
        let drc = drc_answering(batch, PLANNED_DRC).await;
        assert_eq!(
            drc["open_nets"],
            json!([{ "net": "NET_C", "unconnected_count": 2 }]),
            "{drc:#}"
        );
    }

    /// A NET_D track that ends on the board's NET_C stub, which KiCad moves onto
    /// NET_C, and a NET_C track from its lone via, 1 mm short of the first.
    #[cfg(unix)]
    fn moved_batch() -> Value {
        let track = |from: f64, to: f64, net: &str| {
            json!({
                "start": { "x": from, "y": 100 }, "end": { "x": to, "y": 100 },
                "width": 0.25, "layer": "F.Cu", "net": net
            })
        };
        let mut batch = full_batch();
        batch["tracks"] = json!([track(122.0, 125.0, "NET_D"), track(120.0, 121.0, "NET_C")]);
        batch["vias"] = json!([]);
        batch["drc"] = json!(true);
        batch
    }

    /// What `drc` says of the moved batch when the project excludes both gaps.
    #[cfg(unix)]
    fn assert_moved_and_excluded(drc: &Value) {
        assert_eq!(
            drc["open_nets"],
            json!([{ "net": "NET_C", "unconnected_count": 2 }]),
            "{drc:#}"
        );
        assert_eq!(drc["open_nets_complete"], true, "{drc:#}");
        // As in `run_drc`, an excluded finding is not listed.
        let rules: Vec<&Value> = drc["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|finding| &finding["rule"])
            .collect();
        assert_eq!(rules, ["track_dangling", "track_dangling"], "{drc:#}");
    }

    /// A gap is on the net KiCad's DRC finds its copper on, not the one the
    /// plan asked for, and is still a gap when the project excludes it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_moved_or_excluded_gap_still_leaves_its_net_open() {
        assert_moved_and_excluded(&drc_answering(moved_batch(), MOVED_EXCLUDED_DRC).await);

        // Excluded findings count towards KiCad's limit, so they do here.
        let mut many: Value = serde_json::from_str(MOVED_EXCLUDED_DRC).unwrap();
        let gaps = many["unconnected_items"].as_array_mut().unwrap();
        assert!(gaps.iter().all(|gap| gap["excluded"] == true), "{gaps:?}");
        let other = gaps[0].clone();
        gaps.resize(499, other);
        let drc = drc_answering(moved_batch(), &many.to_string()).await;
        assert_eq!(
            drc["rules_at_kicad_limit"],
            json!({ "unconnected_items": 499 }),
            "{drc:#}"
        );
        assert_eq!(drc["open_nets_complete"], false, "{drc:#}");
    }

    /// A real kicad-cli says the same under the recorded project.
    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "needs a real kicad-cli"]
    async fn kicad_cli_reports_a_moved_or_excluded_gap() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".into());
        let cli = crate::tools::cli::resolve_cli_executable(&cli);
        // An empty profile for the child alone, so it never uses the account's.
        let dir = tempfile::tempdir().unwrap();
        let quoted = |path: &std::path::Path| {
            format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
        };
        let cli = crate::tools::cli::test_support::write_script(
            dir.path(),
            "kicad-cli",
            &format!(
                "#!/bin/sh\nexport KICAD_CONFIG_HOME={}\nexec {} \"$@\"\n",
                quoted(&dir.path().join("config")),
                quoted(&cli)
            ),
            "",
        );
        let kicad = kicad_checking_with(&cli).await;
        std::fs::write(
            kicad.board_path.with_extension("kicad_pro"),
            include_str!(
                "../../../copperpour-core/tests/fixtures/issue_96_moved_excluded.kicad_pro"
            ),
        )
        .unwrap();
        let (is_error, answer) = kicad.call(moved_batch()).await;
        assert!(!is_error, "{answer}");
        assert_moved_and_excluded(&answer["drc"]);
    }

    /// A report that cannot account for every missing connection never reads
    /// as a finished net. The first is kicad-cli's own, of the same copy with
    /// the check ignored: its list is there, and empty.
    #[cfg(unix)]
    #[tokio::test]
    async fn open_nets_are_not_complete_without_the_whole_list() {
        let edited = |edit: fn(&mut Value)| {
            let mut report: Value = serde_json::from_str(PLANNED_DRC).unwrap();
            edit(&mut report);
            report.to_string()
        };
        let both = json!([{ "net": "NET_D", "unconnected_count": 2 }]);
        for (report, open, reason) in [
            (
                UNCONNECTED_IGNORED_DRC.to_string(),
                json!([]),
                "the project's rule severities ignore unconnected_items",
            ),
            (
                edited(|report| {
                    report.as_object_mut().unwrap().remove("unconnected_items");
                }),
                json!([]),
                "has no unconnected_items list",
            ),
            (
                edited(|report| {
                    report.as_object_mut().unwrap().remove("ignored_checks");
                }),
                json!([]),
                "does not say which checks the project ignores",
            ),
            (
                edited(|report| {
                    let missing = report["unconnected_items"].as_array_mut().unwrap();
                    let other = missing[0].clone();
                    missing.resize(499, other);
                }),
                both.clone(),
                "stopped recording unconnected_items at its limit",
            ),
            (
                edited(|report| {
                    for item in report["unconnected_items"][0]["items"]
                        .as_array_mut()
                        .unwrap()
                    {
                        item["description"] = json!("Track on F.Cu, length 4.1750 mm");
                    }
                }),
                both,
                "the net of 1 missing connection could not be read",
            ),
        ] {
            let drc = drc_answering(checked_batch(), &report).await;
            assert_eq!(drc["open_nets"], open, "{reason}: {drc:#}");
            assert_eq!(drc["open_nets_complete"], false, "{reason}: {drc:#}");
            let diagnostic = drc["open_nets_diagnostic"].as_str().unwrap();
            assert!(diagnostic.contains(reason), "{diagnostic}");
        }
    }

    /// With `skip_creepage`, the copy is checked under the project's rules
    /// without their creepage constraints.
    #[cfg(unix)]
    #[tokio::test]
    async fn skip_creepage_checks_the_copy_without_the_projects_creepage() {
        let seen = tempfile::tempdir().unwrap();
        let kicad = kicad_checking_with(&recording_kicad_cli(seen.path())).await;
        std::fs::write(
            kicad.board_path.with_extension("kicad_dru"),
            "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n\
             (rule \"hv\"\n\t(constraint creepage (min 8mm)))\n",
        )
        .unwrap();
        let mut batch = clear_batch();
        batch["drc"] = json!(true);
        batch["skip_creepage"] = json!(true);
        let (is_error, answer) = kicad.call(batch).await;
        assert!(!is_error, "{answer}");
        assert_eq!(answer["drc"]["creepage_skipped"], true, "{answer:#}");
        let rules = std::fs::read_to_string(seen.path().join("rules")).unwrap();
        assert!(rules.contains("mains"), "{rules}");
        assert!(!rules.contains("creepage"), "{rules}");
    }

    /// A DRC that cannot run fails the dry run as an error, reported as one;
    /// nothing is written.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_drc_that_cannot_run_fails_the_dry_run() {
        let dir = tempfile::tempdir().unwrap();
        let cli = crate::tools::cli::test_support::write_script(
            dir.path(),
            "kicad-cli",
            "#!/bin/sh\necho 'Failed to load board' >&2\nexit 1\n",
            "@exit /b 1\r\n",
        );
        let kicad = kicad_checking_with(&cli).await;
        let mut batch = full_batch();
        batch["drc"] = json!(true);
        let (is_error, answer) = kicad.call(batch).await;
        assert!(is_error, "{answer}");
        assert_eq!(kind(&answer), "handler_error", "{answer}");
        assert!(
            answer["message"]
                .as_str()
                .unwrap()
                .contains("the DRC of the board's copy could not run"),
            "{answer}"
        );
        assert_eq!(
            kicad.reports.captured().len(),
            1,
            "a failed DRC is reported"
        );
        for command in ["BeginCommit", "CreateItems", "DeleteItems"] {
            assert_eq!(kicad.count(command), 0, "{:?}", kicad.sent());
        }
        assert!(kicad.on_board().is_empty());
    }

    /// The recorded report's findings of the planned items are those a real
    /// kicad-cli reports on the copy.
    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "needs a real kicad-cli"]
    async fn kicad_cli_reports_the_recorded_findings_on_the_copy() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".into());
        let kicad = kicad_checking_with(std::path::Path::new(&cli)).await;
        let (is_error, answer) = kicad.call(checked_batch()).await;
        assert!(!is_error, "{answer}");
        assert_eq!(
            listed(&answer["drc"]),
            checked_batch_findings(),
            "{answer:#}"
        );
    }
}
