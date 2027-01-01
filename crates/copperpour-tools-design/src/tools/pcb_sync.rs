//! Synchronize a saved schematic design into a live PCB Editor board.

mod footprints;
mod live_board;
mod netlist;
mod plan;

#[cfg(test)]
mod chunk_tests;
#[cfg(test)]
mod tests;

use crate::hex::encode_hex;
use crate::mcp::handler::ToolFailureCapture;
use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::outcome::{self, OutcomeStatus};
use crate::tools::library::PadFabricationProperty;
use crate::tools::library_footprint::{
    CarriedByKiCad, carries_kicad_10_0_7_fields, carries_net_ties,
};
use crate::tools::pcb_board::{BoardWrite, UNREADY_STATUSES, attempt_ipc_write_naming, unready};
use crate::tools::{BoundedList, ToolContext};
use anyhow::Result;
use copperpour_ipc::proto::kiapi::board::types::SymbolPinInfo;
use copperpour_ipc::proto::kiapi::common::types::ElectricalPinType;
use copperpour_ipc::transform::FootprintZoneFrame;
use footprints::{
    UnpreparedFootprint, additions_missing_pads, adds_rule_areas, carries_symbol_units,
    kicad_10_0_7_not_carried, leave_out_unconnected_pins, library_fields_not_carried,
    net_ties_not_carried, prepare_additions, prepare_replacements,
    replacements_that_cannot_be_built, symbol_units_not_carried, unsupported_features_not_carried,
};
use live_board::{
    acknowledged_apply_drc, acknowledged_apply_evidence, acknowledged_changes,
    build_mutation_items, carried_copper, connected_zone_pads,
    copper_connected_to_acknowledged_pads, copper_left_on_old_nets, copper_net_updates,
    create_sync_items_in, footprint_shapes, footprints_still_on_board, kicad_version,
    read_copper_items, read_tracks, references_with_open_polygons, snapshot_board, track_nets,
    updates_not_carried, verify_board_matches_what_was_sent,
};
use netlist::{apply_saved_symbol_flags, parse_exported_netlist, saved_hierarchy_files};
use plan::{
    changed_pad_count, clear_changes, conflict, leave_out_updates, plan_copper_nets,
    plan_sync_acknowledging, planned_deletions, refresh_revision_with_staging, refuse_plan,
    restage_additions, skip_parts,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub fn tool() -> crate::tools::ToolDef {
    crate::tool!(
            "update_pcb_from_schematic",
            "Plan saved schematic hierarchy changes or apply them to the live PCB in one \
             KiCad undo commit. \
             Defaults to a non-mutating dry run; apply requires its exact plan revision. \
             Preserves placement, routing, board-only footprints, and footprint artwork. \
             A footprint linked to any unit of a multi-unit symbol is that symbol's, as \
             KiCad's Update PCB matches it, and keeps its link. \
             A symbol with no footprint assigned is reported under `unassigned_footprints` \
             and the sync proceeds for every other component. A pin KiCad left \
             unconnected, alone on an `unconnected-…` net or with a no-connect pin type, \
             needs no pad: a keyed header's footprint, with no pad at the key, takes \
             every other net. A part the dry run finds \
             cannot be built is skipped and every other part is still synced, as KiCad's \
             Update PCB reports its errors and commits the rest: a library footprint that \
             cannot be placed, a connected pad its footprint does not have, an update of a \
             footprint that owns groups or variants, or points before KiCad 10.0.7, which \
             KiCad's API would drop, or a locked zone, which it would unlock, \
             or a replacement footprint that cannot be read or rebuilt, lacks a connected \
             pad or would drop a pad that carries a net. Skipped parts are listed under \
             `skipped_footprints` in the dry run and the apply, each with its diagnostic \
             (an added footprint's names every part that needs it), and counted as \
             `coverage.skipped_footprint`. With nothing else to apply, or when the board \
             KiCad wrote cannot be read for an update, the dry run is a conflict with \
             those diagnostics. \
             A footprint the schematic names differently is replaced in place, as KiCad's \
             Update PCB replaces it (`replace_footprint` in the change): it keeps its \
             position, rotation, side, nets and pin functions, and takes the new library \
             footprint's pads, artwork, texts, properties and 3D models before the \
             schematic's fields and value are set; a locked footprint keeps its footprint, \
             with a `footprint_locked_not_replaced` note that refuses nothing. \
             A pad net change on a net routed copper uses is a `routed_pad_net_change` \
             conflict; naming its `reference` and `net_change` in `acknowledged_net_changes` \
             plans it as KiCad's Update PCB makes it: KiCad moves the copper connected to a \
             pad only when it reaches no pad keeping another net, and each via and copper zone \
             whose net leaves the schematic \
             moves as KiCad's `updateCopperZoneNets` moves it, a zone to the new net of a pad \
             connected to it, else to where its net's pads go, listed in `copper_net_changes` \
             and sent in the same commit. A via or zone on such a net that no pad leads off \
             stays while a pad keeps the net, with a `via_net_not_in_schematic` or \
             `zone_net_not_in_schematic` note; a zone on a net whose name starts with a \
             schematic net's name stays without one. Where no pad keeps it, KiCad's Update PCB \
             removes the net and its copper goes to no net, so the plan lists there, with \
             `to` empty, each such via and zone and each track and arc on the net (`kind` \
             `track` or `arc`), even when nothing else changes. It leaves to KiCad's commit \
             the copper KiCad lists as connected to a reassigned pad, through a zone too, \
             unless it is routed only to pads that take two nets or none. \
             The apply of that dry run's plan then reports `routed_copper`, each named net's \
             copper before and after as KiCad's commit left it, and `drc` of the result, and \
             names the copper still connected to a reassigned pad on its old net \
             (`connected_copper_on_old_net`; when KiCad's pre-commit list joins the pad to a \
             filled zone, only copper chained to the pad's centre by track and arc ends and \
             via centres that meet exactly, layer by layer, is named, and the rest of that \
             list still on the old net is counted per pad in `connected_copper_through_zone` \
             for inspection) and the other tracks left on such an old net \
             when it left the schematic (`track_net_not_in_schematic`); it does not list all \
             copper on an old net, and tracks left on other nets that left the schematic are \
             not named. When that check cannot run, for example on KiCad before 10.0.1, a \
             `connected_copper_unchecked` note says so; then inspect the board. When KiCad \
             cannot list a reassigned pad's connected copper, the note is in the dry run too \
             when a track is on a net the schematic does not have, and no track on a net \
             such a pad leaves for another is moved; the apply is partial when the plan left \
             such a track on a net KiCad removes, whether or not KiCad's commit moved it. \
             KiCad busy for that read refuses the plan. \
             A board footprint no symbol matched is kept and counted in \
             `coverage.board_only_preserved`; `footprints_without_symbols` names each one \
             without the board-only attribute (KiCad's \"Not in schematic\"), with its \
             `reason`: `symbol_removed`, or `excluded_from_board` for the footprint of a \
             symbol marked Exclude from board, which KiCad's Update PCB handles the same \
             way. With \
             `delete_footprints_without_symbols`, as KiCad's \"Delete footprints with no \
             symbols\", the plan deletes those in the same commit as `delete` changes \
             (`coverage.footprints_deleted`), never a board-only one; a locked one is kept \
             with a `footprint_locked_not_deleted` note that refuses nothing. \
             Added footprints are staged in bounded columns beside the board as KiCad \
             measured it; a plan that would stage one past KiCad's coordinate limit is \
             refused as `plan_blocked` with a `staging_out_of_range` diagnostic, and no PCB \
             change is sent. `staging` names the item classes KiCad would not list, so a \
             partial or unmeasured board is never reported as complete or empty. `changes` lists the first `limit` \
             planned changes, `changes_count` all of them; `output` writes the whole \
             response to a file. `outcome` distinguishes refused requests, verified \
             completion, partial results and uncertain commits. Inspect the live board \
             before retrying a partial or uncertain apply.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Saved root .kicad_sch path" },
                    "board": { "type": "string", "description": "Matching .kicad_pcb path currently open in KiCad" },
                    "dry_run": { "type": "boolean", "description": "Plan without changing the board", "default": true },
                    "expected_plan_revision": { "type": "string", "description": "Required for apply; exact revision returned by the latest dry run" },
                    "acknowledged_net_changes": {
                        "type": "array",
                        "description": "Routed pad net changes to plan anyway, each a routed_pad_net_change diagnostic's reference and net_change; one the plan does not report is a conflict",
                        "items": {
                            "type": "object",
                            "properties": {
                                "reference": { "type": "string" },
                                "pad": { "type": "string" },
                                "from": { "type": "string" },
                                "to": { "type": "string" }
                            },
                            "required": ["reference", "pad", "from", "to"]
                        }
                    },
                    "delete_footprints_without_symbols": { "type": "boolean", "description": "Delete each unlocked footprint no symbol matched, the footprints of symbols marked Exclude from board included, apart from board-only ones, in the same commit; the dry run plans them as delete changes", "default": false },
                    "limit": { "type": "integer", "minimum": 0, "description": "Maximum planned changes to list; the plan and its revision stay whole", "default": 50 },
                    "output": { "type": "string", "minLength": 1, "description": "Optional path to write the whole response JSON, every change listed" }
                },
                "required": ["schematic", "board"]
            }),
            |args, ctx| async move {
                handle_update_pcb_from_schematic(args, ctx).await
            }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExportedDesign {
    /// UUID of the requested root schematic sheet, used to normalize
    /// root-prefixed PCB footprint paths (`/<root>/<sheet...>/<symbol>`)
    /// against root-relative netlist paths (`/<sheet...>/<symbol>`) (#82).
    root_sheet_uuid: Option<String>,
    components: Vec<DesignComponent>,
    skipped: Vec<SkippedComponent>,
    /// Components the export names but carries no `(footprint …)` for: their
    /// `Footprint` property is empty. Nothing can be placed for them, so they
    /// are reported rather than planned — and never fatal (#507).
    unassigned: Vec<UnassignedComponent>,
    /// Every net the export connects to a pin, footprint or not: the nets
    /// KiCad's Update PCB reads as the netlist's (`updateCopperZoneNets`,
    /// #862).
    net_names: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UnassignedComponent {
    reference: String,
    value: String,
    lib_id: Option<String>,
    symbol_path: String,
}

/// What the board holds for a component whose schematic footprint is empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum UnassignedBoardState {
    /// No footprint on the board: nothing is added, the part is reported.
    Absent,
    /// A footprint with this identity or reference already exists; it is left
    /// exactly as it is, the way eeschema skips "cannot update … no footprint
    /// assigned" and continues.
    Kept,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct UnassignedFootprint {
    reference: String,
    value: String,
    lib_id: Option<String>,
    symbol_path: String,
    board_state: UnassignedBoardState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SkippedComponent {
    reference: String,
    symbol_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DesignComponent {
    reference: String,
    value: String,
    footprint_id: String,
    /// The first unit's path, the one an added footprint is linked to.
    symbol_path: String,
    /// The path of each other unit of a multi-unit symbol, in the order the
    /// netlist's `tstamps` lists them. A board footprint linked to any unit
    /// is this component's, as KiCad's Update PCB matches it.
    other_unit_paths: Vec<String>,
    dnp: bool,
    /// The symbol's Exclude from BOM: the part stays on the board, its
    /// footprint marked, as KiCad's Update PCB marks it (#875).
    exclude_from_bom: bool,
    /// The symbol's Exclude from position files, which KiCad's Update PCB
    /// sets on the footprint the same way (#1165).
    exclude_from_pos_files: bool,
    pad_nets: BTreeMap<String, String>,
    /// Each pin's function and type, by number, which KiCad's Update PCB
    /// gives the pad of that number (#895).
    pad_pins: BTreeMap<String, PadPin>,
    /// The pins KiCad left unconnected: each alone on its net, which is an
    /// `unconnected-…` net or has a no-connect pin type. They connect
    /// nothing, so a footprint with no pad for one (a keyed header's key)
    /// takes every other net (`nets_for_pads`).
    unconnected_pins: BTreeSet<String>,
    /// The symbol fields KiCad's Update PCB copies onto the footprint, in the
    /// order the netlist lists them (#788).
    fields: Vec<SymbolField>,
    /// The sheet KiCad's Update PCB gives the footprint (#237).
    sheet: SymbolSheet,
}

impl DesignComponent {
    /// The path of each unit, the first unit's first.
    fn unit_paths(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.symbol_path.as_str())
            .chain(self.other_unit_paths.iter().map(String::as_str))
    }
}

/// A symbol field to copy onto the footprint. An empty value is still a field:
/// KiCad's netlist reader keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct SymbolField {
    name: String,
    value: String,
}

/// The sheet a symbol is placed on, its library symbol's footprint filters
/// and its units' pins, which KiCad's Update PCB sets on the footprint. Rule
/// areas generated from sheets, and Repeat Layout with them, find a sheet's
/// footprints by `sheet_name` (#237).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
struct SymbolSheet {
    sheet_name: String,
    sheet_file: String,
    footprint_filters: String,
    /// Which pins belong to each unit, in the netlist's order, as KiCad's
    /// Update PCB compares and sets them (`updateComponentUnits`). KiCad's API
    /// carries them from 10.0.8 (#682).
    symbol_units: Vec<SymbolUnit>,
}

/// One unit of a symbol and the numbers of its pins.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
struct SymbolUnit {
    name: String,
    pin_numbers: Vec<String>,
}

impl SymbolSheet {
    fn of(footprint: &copperpour_ipc::proto::kiapi::board::types::FootprintInstance) -> Self {
        Self {
            sheet_name: footprint.symbol_sheet_name.clone(),
            sheet_file: footprint.symbol_sheet_filename.clone(),
            footprint_filters: footprint.symbol_footprint_filters.clone(),
            symbol_units: footprint
                .symbol_units
                .iter()
                .map(|unit| SymbolUnit {
                    name: unit.name.clone(),
                    pin_numbers: unit.pin_numbers.clone(),
                })
                .collect(),
        }
    }

    fn listed(&self) -> String {
        let units = self
            .symbol_units
            .iter()
            .map(|unit| format!("{:?} {:?}", unit.name, unit.pin_numbers))
            .collect::<Vec<_>>();
        format!(
            "sheet name {:?}, sheet file {:?}, footprint filters {:?}, symbol units [{}]",
            self.sheet_name,
            self.sheet_file,
            self.footprint_filters,
            units.join(", ")
        )
    }
}

/// The schematic pin a pad stands for: its function, the pin's name made
/// unique with its number (`+_3`), and its electrical type as KiCad's netlist
/// spells it (`input`, `passive+no_connect`). KiCad's Update PCB gives each
/// pad its pin's and clears both on a pad no pin has
/// (`updateComponentPadConnections`, #895).
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct PadPin {
    pin_function: String,
    pin_type: String,
}

/// KiCad's netlist name for each electrical type its API carries
/// (`parsePinType` and `ToProtoEnum<ELECTRICAL_PINTYPE>`, KiCad 10.0.8
/// `pcbnew/pad.cpp:160-173`, `common/api/api_enums.cpp:545-556`).
const PIN_TYPES: [(&str, ElectricalPinType); 12] = [
    ("input", ElectricalPinType::EptInput),
    ("output", ElectricalPinType::EptOutput),
    ("bidirectional", ElectricalPinType::EptBidirectional),
    ("tri_state", ElectricalPinType::EptTristate),
    ("passive", ElectricalPinType::EptPassive),
    ("free", ElectricalPinType::EptFree),
    ("unspecified", ElectricalPinType::EptUnspecified),
    ("power_in", ElectricalPinType::EptPowerInput),
    ("power_out", ElectricalPinType::EptPowerOutput),
    ("open_collector", ElectricalPinType::EptOpenCollector),
    ("open_emitter", ElectricalPinType::EptOpenEmitter),
    ("no_connect", ElectricalPinType::EptNoConnect),
];

impl PadPin {
    /// A netlist node's pin as KiCad holds it once its API has carried it, so
    /// a type the API cannot name does not plan the same update again.
    fn from_netlist(pin_function: &str, pin_type: &str) -> Self {
        let sent = Self {
            pin_function: pin_function.to_string(),
            pin_type: pin_type.to_string(),
        };
        Self::of(Some(&sent.symbol_pin()))
    }

    /// The pin as KiCad's API carries it: the type named before any `+`, and
    /// whether it ends in `+no_connect` (`parsePinType`). A type KiCad does not
    /// name is unknown.
    fn symbol_pin(&self) -> SymbolPinInfo {
        let named = self.pin_type.split('+').next().unwrap_or_default();
        let pin_type = PIN_TYPES
            .iter()
            .find(|(name, _)| *name == named)
            .map_or(ElectricalPinType::EptUnknown, |(_, pin_type)| *pin_type);
        SymbolPinInfo {
            name: self.pin_function.clone(),
            r#type: pin_type as i32,
            no_connect: self.pin_type.ends_with("+no_connect"),
        }
    }

    /// A pad's pin as KiCad's API reports it, spelled as `PAD::Deserialize`
    /// spells it (KiCad 10.0.8 `pcbnew/pad.cpp:258-266`): an unknown type is
    /// none, and `no_connect` is kept only with a type.
    fn of(pin: Option<&SymbolPinInfo>) -> Self {
        let Some(pin) = pin else {
            return Self::default();
        };
        let pin_type = PIN_TYPES
            .iter()
            .find(|(_, pin_type)| *pin_type as i32 == pin.r#type)
            .map(|(name, _)| {
                if pin.no_connect {
                    format!("{name}+no_connect")
                } else {
                    name.to_string()
                }
            })
            .unwrap_or_default();
        Self {
            pin_function: pin.name.clone(),
            pin_type,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
struct Point {
    x: f64,
    y: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
struct Bounds {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct BoardFootprint {
    kiid: String,
    reference: String,
    value: String,
    footprint_id: String,
    symbol_path: Option<String>,
    pad_nets: BTreeMap<String, String>,
    /// Every pad the live footprint has, netted or not. `pad_nets` holds only
    /// pads that carry a net, so it cannot answer whether a pad exists.
    pad_numbers: BTreeSet<String>,
    /// Each pad's pin, by number (#895).
    pad_pins: BTreeMap<String, PadPin>,
    position: Point,
    rotation: f64,
    layer: String,
    locked: bool,
    dnp: bool,
    exclude_from_bom: bool,
    exclude_from_pos_files: bool,
    not_in_schematic: bool,
    /// Every field but Reference and Value, by name: Datasheet, Description
    /// and the custom ones (#788).
    fields: BTreeMap<String, String>,
    /// The sheet the live footprint carries (#237).
    sheet: SymbolSheet,
}

#[derive(Debug, Clone, PartialEq)]
struct BoardState {
    footprints: Vec<BoardFootprint>,
    /// Net name to the number of routed copper objects (tracks, arcs, vias,
    /// and zones) carrying the net.
    routed_nets: BTreeMap<String, usize>,
    bounds: Bounds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum PlanStatus {
    Ready,
    Noop,
    Conflict,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
struct CountPair {
    planned: usize,
    applied: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
struct SyncCounts {
    added: CountPair,
    updated: CountPair,
    pads_reassigned: CountPair,
    board_only_preserved: CountPair,
    skipped_by_flag: CountPair,
    /// Schematic components with no footprint assigned: reported, never
    /// planned, never fatal (#507).
    unassigned_footprint: CountPair,
    /// Parts left out because the preflight found their footprint cannot be
    /// built or updated; listed in `skipped_footprints`, never fatal to the
    /// rest (`skip_parts`).
    skipped_footprint: CountPair,
    /// Footprints with no symbol deleted on request
    /// (`delete_footprints_without_symbols`, #861).
    deleted: CountPair,
    /// Vias and copper zones moved off a net that left the schematic (#862).
    copper_net_changes: CountPair,
    conflicts: CountPair,
}

/// A board footprint no schematic symbol matched, without the board-only
/// attribute, that the plan keeps (#861). KiCad's Update PCB deletes such a
/// footprint with **Delete footprints with no symbols**; a footprint with the
/// board-only attribute (a logo, a mounting hole) is never listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct FootprintWithoutSymbol {
    reference: String,
    kiid: String,
    footprint_id: String,
    locked: bool,
    reason: WithoutSymbolReason,
}

/// Why no symbol matched a board footprint (#870).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum WithoutSymbolReason {
    /// No symbol in the schematic has the footprint's identity.
    SymbolRemoved,
    /// Its symbol is marked Exclude from board (`on_board no`).
    ExcludedFromBoard,
}

impl WithoutSymbolReason {
    fn describe(self) -> &'static str {
        match self {
            Self::SymbolRemoved => "has no symbol in the schematic",
            Self::ExcludedFromBoard => "has its symbol excluded from the board",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct PreservedBoardState {
    position: Point,
    rotation: f64,
    layer: String,
    locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PlannedChange {
    Add {
        reference: String,
        value: String,
        footprint_id: String,
        symbol_path: String,
        dnp: bool,
        exclude_from_bom: bool,
        exclude_from_pos_files: bool,
        pad_nets: BTreeMap<String, String>,
        /// The component's `unconnected_pins`, which the library footprint
        /// need not have (`leave_out_unconnected_pins`).
        #[serde(skip)]
        unconnected_pins: BTreeSet<String>,
        /// Every pin the footprint's pads receive, by pad number (#895).
        pad_pins: BTreeMap<String, PadPin>,
        position: Point,
        /// Every symbol field the footprint receives.
        fields: Vec<SymbolField>,
        /// The sheet the footprint receives (#237).
        #[serde(flatten)]
        sheet: SymbolSheet,
    },
    Update {
        kiid: String,
        reference: String,
        value: String,
        symbol_path: String,
        dnp: bool,
        exclude_from_bom: bool,
        exclude_from_pos_files: bool,
        pad_nets: BTreeMap<String, String>,
        /// The component's `unconnected_pins`, which a replacement footprint
        /// need not have (`leave_out_unconnected_pins`).
        #[serde(skip)]
        unconnected_pins: BTreeSet<String>,
        /// Only the pads whose pin the footprint lacks or differs on, each
        /// with the pin it takes; an empty pin clears one (#895).
        pad_pins: BTreeMap<String, PadPin>,
        preserve: PreservedBoardState,
        /// Only the symbol fields whose value the footprint lacks or differs on.
        fields: Vec<SymbolField>,
        /// The sheet the footprint takes, whether or not it differs (#237).
        #[serde(flatten)]
        sheet: SymbolSheet,
        /// The footprint differs from its symbol in its sheet, its units or
        /// its pads' pins alone (#237, #682, #895).
        #[serde(skip)]
        sheet_only: bool,
        /// The schematic names another footprint: the placed one is rebuilt
        /// from it in place (`pcb_footprint_update::replace_footprint`).
        #[serde(skip_serializing_if = "Option::is_none")]
        replace_footprint: Option<ReplacedFootprint>,
    },
    /// A footprint no symbol matched, deleted on request
    /// (`delete_footprints_without_symbols`, #861).
    Delete {
        kiid: String,
        reference: String,
        footprint_id: String,
        reason: WithoutSymbolReason,
    },
}

/// The footprint a planned update replaces, and the one it replaces it with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ReplacedFootprint {
    from: String,
    to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct SyncDiagnostic {
    code: String,
    message: String,
    /// The one part the diagnostic concerns; `None` when it concerns several
    /// parts or the board as a whole.
    reference: Option<String>,
    /// Every part the diagnostic concerns. One unusable library footprint
    /// blocks each part that uses it, and the caller has to be told all of
    /// them to know what to substitute (#657).
    references: Vec<String>,
    /// The library footprint the diagnostic is about, when it is about one.
    footprint_id: Option<String>,
    /// The pad net change a `routed_pad_net_change` diagnostic is about, or
    /// that an acknowledgement let through (#38). Absent from every other
    /// diagnostic.
    #[serde(skip_serializing_if = "Option::is_none")]
    net_change: Option<NetChange>,
    /// The via or copper zone a note is about (#862). Absent from every
    /// other diagnostic.
    #[serde(skip_serializing_if = "Option::is_none")]
    kiid: Option<String>,
}

/// One pad's net change on a footprint the diagnostic names (#38).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct NetChange {
    pad: String,
    from: String,
    to: String,
}

/// A routed pad net change the caller accepts: a `routed_pad_net_change`
/// diagnostic's `reference` and its `net_change` (#38).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AcknowledgedNetChange {
    reference: String,
    pad: String,
    from: String,
    to: String,
}

/// The routed copper on one net an acknowledged change names: tracks, arcs,
/// vias and copper zones carrying it before the commit, and after it as KiCad
/// reads it back (#38).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct RoutedCopper {
    net: String,
    before_count: usize,
    after_count: usize,
}

/// A via, a copper zone, a track or an arc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum CopperKind {
    Via,
    Zone,
    Track,
    Arc,
}

/// A via, copper zone, track or arc on the board, as the sync reads it to
/// move the ones whose net leaves the schematic (#862, #1249). Rule areas
/// are not copper.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CopperItem {
    kind: CopperKind,
    kiid: String,
    /// Empty for an item on no net.
    net: String,
    /// The zone's name; empty for any other item or an unnamed zone.
    name: String,
}

/// Copper the plan moves off a net that left the schematic, as KiCad's
/// Update PCB moves it (#862): onto a new net, or onto no net, `to` empty,
/// where KiCad removes the net (#1249).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct CopperNetChange {
    kind: CopperKind,
    kiid: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    name: String,
    from: String,
    to: String,
}

/// What an apply that took acknowledged net changes leaves for DRC (#38).
#[derive(Debug, Clone, PartialEq)]
struct AcknowledgedApply {
    routed_copper: Option<Vec<RoutedCopper>>,
    drc: Option<serde_json::Value>,
    drc_complete: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct SyncPlan {
    status: PlanStatus,
    plan_revision: String,
    counts: SyncCounts,
    changes: Vec<PlannedChange>,
    diagnostics: Vec<SyncDiagnostic>,
    #[serde(skip)]
    locked_omission: bool,
    /// Survives a conflict: it is a report about the schematic, not a change
    /// the plan would make.
    unassigned: Vec<UnassignedFootprint>,
    /// Why each skipped part was left out of the plan (`skip_parts`), with
    /// the preflight's own diagnostic. Part of the plan's identity: what was
    /// left out is part of what was reviewed.
    skipped: Vec<SyncDiagnostic>,
    /// The footprints on the board `plan_sync` found it cannot update, each
    /// with why. The handler skips them with the parts its own preflight
    /// refuses (`skip_parts`), so one of them does not stop the sync of
    /// every other part.
    #[serde(skip)]
    refused_updates: Vec<SyncDiagnostic>,
    /// The footprints no symbol matched that the plan keeps, apart from those
    /// with the board-only attribute (#861). Those it deletes are `Delete`
    /// changes instead.
    without_symbols: Vec<FootprintWithoutSymbol>,
    /// The copper the plan moves off nets that leave the schematic (#862,
    /// #1249), set by the handler (`plan_copper_nets`). Part of the plan's
    /// identity.
    copper_net_changes: Vec<CopperNetChange>,
    /// What the live board's measured extent was, set from the snapshot the
    /// plan was made against, so the dry run and the apply report the same.
    /// Not part of the plan's identity: `sync_response` reports it.
    #[serde(skip)]
    staging: Option<StagingEvidence>,
    /// Set by an apply that took acknowledged net changes; `sync_response`
    /// reports it.
    #[serde(skip)]
    acknowledged_apply: Option<AcknowledgedApply>,
    /// Set on a plan refused before any edit as a typed error (#1199), which
    /// `sync_response` reports with `message` and `error`, and as an error.
    #[serde(skip)]
    blocked: Option<Blocked>,
}

/// Why a plan was refused before any edit, as `sync_response` reports it.
#[derive(Debug, Clone, PartialEq)]
struct Blocked {
    message: String,
    /// `error.reasons`: one per refused part.
    reasons: Vec<String>,
}

/// What added footprints were staged beside (#688).
///
/// Additions go to the right of the board's measured extent. KiCad 10.0.5
/// will not list tables or generators (KiCad 10.0.7+ lists tables and still
/// declines generators), so a live board is never measured whole: the evidence
/// says which classes were left out, and tells a board with no items apart from
/// one whose items could not be measured. Neither refuses the sync; staging is
/// a starting position the caller can move.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StagingEvidence {
    /// KiCad measured at least one item.
    measured: bool,
    unavailable: Vec<copperpour_ipc::IpcUnavailableItemClass>,
}

impl StagingEvidence {
    fn of(bounds: &copperpour_ipc::IpcBoardBounds) -> Self {
        Self {
            measured: bounds.extents.is_some(),
            unavailable: bounds.unavailable.clone(),
        }
    }

    /// What the staged positions were computed from.
    fn basis(&self) -> &'static str {
        match (self.measured, self.unavailable.is_empty()) {
            // Every class listed and measured.
            (true, true) => "complete_geometry",
            // Beside the items KiCad measured; the listed classes are not in it.
            (true, false) => "partial_geometry",
            // Every class listed, and none held an item.
            (false, true) => "empty_board",
            // Nothing measured, but some classes could not be listed, so the
            // board is not known to be empty. Staged from the origin.
            (false, false) => "no_measured_geometry",
        }
    }

    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "basis": self.basis(),
            "unavailable_item_classes": self
                .unavailable
                .iter()
                .map(super::pcb_board::unavailable_item_class)
                .collect::<Vec<_>>(),
        })
    }
}

#[derive(Debug)]
struct LiveSnapshot {
    state: BoardState,
    /// What `state.bounds` was measured from.
    staging: StagingEvidence,
    items: BTreeMap<String, prost_types::Any>,
    net_codes: BTreeMap<String, i32>,
    /// Counts observed before commit. An unreadable zone can belong to any
    /// net, so the counts are unavailable even if that zone is readable later.
    routed_copper: Option<BTreeMap<String, usize>>,
    /// The board's vias and copper zones, in KiCad's order (#862).
    copper: Vec<CopperItem>,
    /// The board's tracks and arcs (#1249).
    tracks: Vec<CopperItem>,
    /// Each of `copper` and `tracks` as KiCad listed it, by KIID.
    copper_items: BTreeMap<String, prost_types::Any>,
    /// Each footprint pad's footprint KIID and pad number, by the pad's KIID.
    pad_owners: BTreeMap<String, (String, String)>,
    document: copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
}

#[derive(Debug)]
struct PreparedFootprint {
    pads: Vec<copperpour_ipc::IpcPadDefinition>,
    graphics: Vec<copperpour_ipc::IpcGraphicDefinition>,
    fields: copperpour_ipc::IpcFieldPlacement,
    /// The library's `(attr …)`: mounting style and exclusion flags.
    attributes: copperpour_ipc::proto::kiapi::board::types::FootprintAttributes,
    /// The library's description and keywords, which KiCad keeps on the
    /// footprint definition.
    description_and_keywords: copperpour_ipc::proto::kiapi::board::types::FootprintAttributes,
    models: Vec<copperpour_ipc::proto::kiapi::board::types::Footprint3DModel>,
    /// The library's properties as typed fields, or why they could not be
    /// read. Unreadable properties never refuse the part (#789).
    library_fields: std::result::Result<super::library_footprint::LibraryProperties, String>,
    /// Each pad's fabrication property, in the order of `pads` (#149).
    pad_properties: Vec<PadFabricationProperty>,
    /// Each pad's zone connection and thermal relief settings, in the order of `pads`.
    pad_zones: Vec<super::library_footprint::PadZoneSettings>,
    /// Each pad's own solder mask and paste margins, in the order of `pads`.
    pad_margins: Vec<super::library_footprint::SolderMargins>,
    /// The footprint's own solder mask and paste margins.
    margins: super::library_footprint::SolderMargins,
    /// The footprint's own copper clearance override, `None` when inherited.
    copper_clearance: Option<copperpour_ipc::proto::kiapi::common::types::Distance>,
    /// The footprint's own zone connection, `None` without the clause.
    zone_connection: Option<copperpour_ipc::proto::kiapi::board::types::ZoneConnectionStyle>,
    /// The footprint's private layers, sorted as KiCad serializes `LSET`.
    private_layers: Vec<i32>,
    /// Reference points declared in the library footprint.
    points: Vec<super::library_footprint::LibraryPoint>,
    /// The library's net-tie pad groups, which KiCad's API keeps from 10.0.1
    /// (#85).
    net_ties: Vec<copperpour_ipc::proto::kiapi::board::types::NetTieDefinition>,
    /// The library's rule areas, which an addition carries as placement does
    /// (#1244).
    rule_areas: Vec<super::library_footprint::LibraryRuleArea>,
    /// Library footprint clauses or children that typed placement leaves out.
    unsupported: Vec<String>,
    /// The box around everything the footprint sends, footprint-local mm.
    extent: Bounds,
}

pub(crate) async fn handle_update_pcb_from_schematic(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> Result<CallToolResult> {
    let schematic = crate::tools::get_path(args, "schematic")?;
    let board = crate::tools::get_path(args, "board")?;
    let refused = |result| sync_refused(result, &board, "unresolved");
    let dry_run = args["dry_run"].as_bool().unwrap_or(true);
    let expected_revision = args["expected_plan_revision"].as_str().map(str::to_string);
    let delete_without_symbols = args["delete_footprints_without_symbols"]
        .as_bool()
        .unwrap_or(false);
    let options = ResponseOptions::from_args(args);
    if !dry_run && expected_revision.is_none() {
        return Ok(refused(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::InvalidArgument {
                field: "expected_plan_revision".to_string(),
                reason: "required when dry_run is false".to_string(),
            },
            "Apply requires the plan revision returned by a current dry run.",
        )));
    }
    let acknowledged = match &args["acknowledged_net_changes"] {
        serde_json::Value::Null => BTreeSet::new(),
        value => match serde_json::from_value::<Vec<AcknowledgedNetChange>>(value.clone()) {
            Ok(changes) => changes.into_iter().collect::<BTreeSet<_>>(),
            Err(error) => {
                return Ok(refused(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::InvalidArgument {
                        field: "acknowledged_net_changes".to_string(),
                        reason: error.to_string(),
                    },
                    "Each acknowledged net change names a reference, pad, from and to, copied \
                     from a routed_pad_net_change diagnostic. Nothing was planned or applied.",
                )));
            }
        },
    };
    if !schematic.exists() || !board.exists() {
        let missing = if !schematic.exists() {
            &schematic
        } else {
            &board
        };
        return Ok(refused(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::file_not_found(missing),
            format!("{} does not exist", missing.display()),
        )));
    }

    let hierarchy = match saved_hierarchy_files(&schematic) {
        Ok(files) => files,
        Err(error) => {
            return Ok(refused(preflight_refusal(
                "saved schematic preflight failed",
                error,
            )));
        }
    };
    // Refused before the board is read, as `run_drc` refuses its report path.
    // The hierarchy holds the root schematic and every sheet below it.
    if let Some(output) = &options.output {
        let sources = hierarchy
            .iter()
            .map(PathBuf::as_path)
            .chain([board.as_path()])
            .collect::<Vec<_>>();
        if super::drc::output_is_unusable(output, &sources) {
            return Ok(refused(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "output".to_string(),
                    reason: "destination aliases the board or a schematic file, is a directory \
                             or has a non-directory ancestor"
                        .to_string(),
                },
                "Choose a writable file path for the response. Nothing was planned or applied.",
            )));
        }
        let nothing_done = "Nothing was planned or applied.";
        // The board's project and custom-rules files too, as `run_drc`
        // protects them.
        match super::drc::report_destination_is_safe(output, &board) {
            Ok(true) => {}
            Ok(false) => {
                return Ok(refused(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::InvalidArgument {
                        field: "output".to_string(),
                        reason: "destination overlaps the board's project or custom-rules \
                                 file, is a schematic file, or cannot be resolved safely"
                            .to_string(),
                    },
                    "Choose a writable file path for the response. Nothing was planned or \
                     applied.",
                )));
            }
            Err(error) => {
                if let Some(reason) = super::cli_refusal::output_io_reason(output, &error) {
                    let reason = format!("{reason} {nothing_done}");
                    return Ok(refused(crate::tools::invalid_arg("output", reason)));
                }
                let reason = format!(
                    "could not resolve report destination {}: {error}",
                    output.display()
                );
                return Ok(refused(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::HandlerError {
                        reason: reason.clone(),
                    },
                    format!("Tool error: {reason}"),
                )));
            }
        }
        match super::cli_refusal::output_folder_refusal("output", output, nothing_done) {
            Ok(None) => {}
            Ok(Some(refusal)) => return Ok(refused(refusal)),
            Err(error) => {
                let reason = format!("{error:#}");
                return Ok(refused(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::HandlerError {
                        reason: reason.clone(),
                    },
                    format!("Tool error: {reason}. {nothing_done}"),
                )));
            }
        }
    }
    let temp = match tempfile::Builder::new().suffix(".net").tempfile() {
        Ok(temp) => temp,
        Err(error) => {
            return Ok(refused(conflict_result(format!(
                "could not prepare netlist export: {error:#}"
            ))));
        }
    };
    if let Err(error) =
        super::cli::export_netlist(&ctx.config.kicad_cli, &schematic, temp.path(), "kicadsexpr")
            .await
    {
        return Ok(refused(conflict_result(format!(
            "KiCad netlist export failed: {error:#}"
        ))));
    }
    let netlist_source = match std::fs::read_to_string(temp.path()) {
        Ok(source) => source,
        Err(error) => {
            return Ok(refused(conflict_result(format!(
                "KiCad netlist export could not be read: {error}"
            ))));
        }
    };
    let mut design = match parse_exported_netlist(&netlist_source) {
        Ok(design) => design,
        Err(error) => {
            return Ok(refused(preflight_refusal(
                "netlist preflight failed",
                error,
            )));
        }
    };
    if let Err(error) = apply_saved_symbol_flags(&hierarchy, &mut design) {
        return Ok(refused(preflight_refusal(
            "schematic flag preflight failed",
            error,
        )));
    }

    let what = if dry_run {
        "PCB sync dry run"
    } else {
        "PCB sync apply"
    };
    let ipc_board = board.clone();
    let library_board = board.clone();
    let drc_board = board.clone();
    let cli = ctx.config.kicad_cli.clone();
    let runtime = tokio::runtime::Handle::current();
    let result = attempt_ipc_write_naming(
        ctx,
        &board,
        what,
        sync_preflight_kind,
        move |client, document| {
            let default_capture = |result| Ok((result, ToolFailureCapture::Default));
            let snapshot = match snapshot_board(client, document) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    let error = planning_read_error(error);
                    // KiCad that cannot take requests (`unready_refusal`) is
                    // refused by the gate, with its kind.
                    if copperpour_ipc::PreflightRefusal::from_error(&error).is_some() {
                        return Err(error);
                    }
                    let result = conflict_result(format!(
                        "Cannot read the live board for planning: {error:#}"
                    ));
                    return Ok((
                        sync_refused(result, &ipc_board, SYNC_LIVE_SOURCE),
                        ToolFailureCapture::ReportDiagnostic,
                    ));
                }
            };
            let respond = |plan, status| sync_response(
                plan, status, hierarchy.len(), &options, &ipc_board, SyncExecution::Preview
            );
            let mut asked_version = None;
            // KiCad before 10.0.8 neither serves a footprint's units over its
            // API nor takes them, so the plan leaves them as the board has
            // them and notes each footprint it adds or updates (#682).
            let units_not_carried = if design
                .components
                .iter()
                .any(|component| !component.sheet.symbol_units.is_empty())
            {
                let kicad = kicad_version(client, &mut asked_version)
                    .map_err(planning_read_error)?;
                (!carries_symbol_units(&kicad)).then_some(kicad)
            } else {
                None
            };
            let planned = match units_not_carried {
                None => Cow::Borrowed(&design),
                Some(_) => {
                    let mut without = design.clone();
                    for component in &mut without.components {
                        component.sheet.symbol_units.clear();
                    }
                    Cow::Owned(without)
                }
            };
            let mut plan = plan_sync_acknowledging(
                &netlist_source,
                &planned,
                &snapshot.state,
                &acknowledged,
                delete_without_symbols,
            );
            plan.staging = Some(snapshot.staging.clone());
            let (prepared, unprepared) = prepare_additions(&library_board, &plan);
            // Everything that would fail the apply is found here, so `ready`
            // means ready: each footprint that cannot be prepared, named with
            // the parts that need it, and each connected pad a prepared
            // footprint does not have. So is each updated footprint that would
            // lose what it owns, which the apply would not report. The parts
            // these name are skipped (`skip_parts`), not applied, and so is
            // each footprint on the board that lacks a connected pad, which
            // `plan_sync` found.
            let mut preflight = std::mem::take(&mut plan.refused_updates);
            preflight.extend(
                unprepared
                    .into_iter()
                    .map(UnpreparedFootprint::into_diagnostic),
            );
            preflight.extend(additions_missing_pads(&plan, &prepared));
            // Each replacement's new footprint is read and checked the same
            // way, so `ready` means the apply can build it.
            let replacing = plan.changes.iter().any(|change| {
                matches!(change, PlannedChange::Update { replace_footprint: Some(_), .. })
            });
            let (replacements, copper_layers) = if replacing {
                let kicad = kicad_version(client, &mut asked_version)
                    .map_err(planning_read_error)?;
                let (replacements, refused) =
                    prepare_replacements(&library_board, &plan, &snapshot.state, &kicad);
                preflight.extend(refused);
                let copper = client
                    .get_enabled_layers_in(snapshot.document.clone())
                    .map_err(planning_read_error)?
                    .copper_layer_count;
                preflight.extend(replacements_that_cannot_be_built(
                    &plan,
                    &replacements,
                    copper,
                    &snapshot,
                    FootprintZoneFrame::of(&kicad),
                ));
                (replacements, copper)
            } else {
                (BTreeMap::new(), 0)
            };
            leave_out_unconnected_pins(&mut plan, &prepared, &replacements, &snapshot.state);
            let mut left_out = Vec::new();
            if plan
                .changes
                .iter()
                .any(|change| matches!(change, PlannedChange::Update { .. }))
            {
                let board_text = match client.save_verified_board_snapshot_in(snapshot.document.clone()) {
                    Ok(text) => text,
                    Err(error) => {
                        preflight.push(conflict(
                            "board_snapshot_unavailable",
                            format!(
                                "Cannot check what the updated footprints own: {:#}",
                                planning_read_error(error)
                            ),
                            None,
                        ));
                        refuse_plan(&mut plan, preflight);
                        let mut result = respond(&plan, "conflict");
                        result.is_error = true;
                        return Ok((result, ToolFailureCapture::ReportDiagnostic));
                    }
                };
                let found = updates_not_carried(
                    &plan,
                    &snapshot.state.footprints,
                    &board_text,
                    &snapshot.items,
                    || kicad_version(client, &mut asked_version),
                )
                .map_err(planning_read_error)?;
                preflight.extend(found.refused);
                if found.unknown {
                    refuse_plan(&mut plan, preflight);
                    let mut result = respond(&plan, "conflict");
                    result.is_error |= found.malformed_snapshot;
                    return Ok((result, ToolFailureCapture::ReportDiagnostic));
                }
                left_out = found.left_out;
            }
            // A part the preflight refuses is skipped, as KiCad's Update PCB
            // reports a part it cannot build and updates the rest; a plan
            // left with nothing to apply is refused whole, as before.
            if !preflight.is_empty() {
                let left_out_kiids = left_out
                    .iter()
                    .map(|(kiid, _)| kiid.as_str())
                    .collect::<BTreeSet<_>>();
                if !skip_parts(&mut plan, preflight, &snapshot.state, &left_out_kiids) {
                    return default_capture(respond(&plan, "conflict"));
                }
            }
            let updates_omitted = leave_out_updates(&mut plan, left_out);
            // After the preflight's skips, so a part it left out moves no
            // via or zone (#862).
            let zone_pads = connected_zone_pads(client, &snapshot, &plan, &design.net_names)
                .map_err(planning_read_error)?;
            if zone_pads.unread {
                plan.diagnostics.push(conflict(
                    "zone_pads_not_read",
                    format!(
                        "KiCad {} cannot list the pads connected to a zone (10.0.1+), so a zone \
                         whose net leaves the schematic follows only the net its old net's pads \
                         move to",
                        zone_pads.kicad
                    ),
                    None,
                ));
            }
            // Before the commit, which takes each pad off the net KiCad lists
            // its connected copper on (#1224); it also shows which tracks the
            // commit moves with a pad (#1249). A dry run reads it only when a
            // track is on a net the schematic does not have: otherwise no
            // track can move, and the apply reads it to name what stays.
            let plans_tracks = snapshot
                .tracks
                .iter()
                .any(|track| !track.net.is_empty() && !design.net_names.contains(&track.net));
            let listed = if dry_run && !plans_tracks {
                Ok(Vec::new())
            } else {
                copper_connected_to_acknowledged_pads(client, &snapshot, &plan)
            };
            let connected = match listed {
                Ok(connected) => Some(connected),
                // Refused like any planning read: nothing was sent.
                Err(error) if unready_refusal(&error, "").is_some() => {
                    return Err(planning_read_error(error));
                }
                Err(error) => {
                    plan.diagnostics.push(conflict(
                        "connected_copper_unchecked",
                        format!(
                            "the sync could not list the copper connected to a reassigned pad, \
                             so it moves no track off a net such a pad leaves for another, and \
                             the apply cannot name the connected copper that stays on the pad's \
                             old net: {error:#}"
                        ),
                        None,
                    ));
                    None
                }
            };
            let tracks_left_unchecked = plan_copper_nets(
                &mut plan,
                &snapshot.state,
                &snapshot.copper,
                &snapshot.tracks,
                &design.net_names,
                &zone_pads.pads,
                connected.as_deref().map(carried_copper).as_ref(),
            );
            let out_of_range = restage_additions(&mut plan, &prepared, snapshot.state.bounds);
            if !out_of_range.is_empty() {
                plan.blocked = Some(Blocked {
                    message: format!(
                        "{} addition(s) would be staged past KiCad's coordinate limit; no PCB \
                         change was sent.",
                        out_of_range.len()
                    ),
                    reasons: out_of_range.iter().map(|found| found.message.clone()).collect(),
                });
                refuse_plan(&mut plan, out_of_range);
                return default_capture(respond(&plan, "conflict"));
            }
            // Here too, since the apply sends the footprints before the copper.
            let copper = copper_net_updates(&plan, &snapshot)?;
            client.check_via_teardrops_in(&snapshot.document, &copper)?;
            refresh_revision_with_staging(&mut plan);
            let before_omissions = plan.diagnostics.len();
            plan.diagnostics
                .extend(library_fields_not_carried(&plan, &prepared));
            plan.diagnostics
                .extend(unsupported_features_not_carried(&plan, &prepared));
            // Asked only when a part has a pad property, a reference point,
            // copper with its solder mask open (#1187), a net tie or a rule
            // area (#1680), or a footprint is replaced, so every other sync
            // sends what it sent before #149.
            let needs_10_0_7 = prepared.values().any(|part| {
                super::library_footprint::needs_kicad_10_0_7(
                    &part.pad_properties,
                    &part.points,
                    &part.graphics,
                )
            });
            let has_net_ties = prepared.values().any(|part| !part.net_ties.is_empty());
            let sends_rule_areas = replacing || adds_rule_areas(&plan, &prepared);
            let carried = if needs_10_0_7 || has_net_ties || sends_rule_areas {
                let kicad = kicad_version(client, &mut asked_version)
                    .map_err(planning_read_error)?;
                let carried = CarriedByKiCad {
                    fields_10_0_7: needs_10_0_7 && carries_kicad_10_0_7_fields(&kicad),
                    net_ties: carries_net_ties(&kicad),
                    zone_frame: Some(FootprintZoneFrame::of(&kicad)),
                };
                if needs_10_0_7 && !carried.fields_10_0_7 {
                    plan.diagnostics
                        .extend(kicad_10_0_7_not_carried(&plan, &prepared, &kicad));
                    // The apply sends something else then, so a plan made
                    // on one side of 10.0.7 is stale on the other.
                    let mut hasher = Sha256::new();
                    hasher.update(plan.plan_revision.as_bytes());
                    hasher.update(b"pad_properties_not_carried");
                    plan.plan_revision = encode_hex(&hasher.finalize());
                }
                if has_net_ties && !carried.net_ties {
                    plan.diagnostics
                        .extend(net_ties_not_carried(&plan, &prepared, &kicad));
                    // Likewise on either side of 10.0.1.
                    let mut hasher = Sha256::new();
                    hasher.update(plan.plan_revision.as_bytes());
                    hasher.update(b"net_ties_not_carried");
                    plan.plan_revision = encode_hex(&hasher.finalize());
                }
                carried
            } else {
                CarriedByKiCad::default()
            };
            if let Some(kicad) = &units_not_carried {
                plan.diagnostics
                    .extend(symbol_units_not_carried(&plan, &design, kicad));
            }
            let omissions = updates_omitted || plan.locked_omission || !plan.skipped.is_empty()
                || tracks_left_unchecked || plan.diagnostics.len() > before_omissions;

            if dry_run {
                // As the board holds them: the apply sends each whole.
                let updated = plan.changes.iter().filter_map(|change| match change {
                    PlannedChange::Update { kiid, replace_footprint, .. } => {
                        let item = snapshot.items.get(kiid)?;
                        Some(match replace_footprint {
                            Some(_) => copperpour_ipc::client::with_library_pads(item),
                            None => item.clone(),
                        })
                    }
                    _ => None,
                });
                let sent: Vec<_> = updated.chain(copper).collect();
                client.note_settings_reset_in(&snapshot.document, &sent);
            }
            if dry_run || plan.status == PlanStatus::Conflict {
                let status = match plan.status {
                    PlanStatus::Ready => "ready",
                    PlanStatus::Noop => "noop",
                    PlanStatus::Conflict => "conflict",
                };
                return default_capture(respond(&plan, status));
            }
            if expected_revision.as_deref() != Some(plan.plan_revision.as_str()) {
                plan.status = PlanStatus::Conflict;
                plan.counts.conflicts.planned += 1;
                plan.diagnostics.push(conflict(
                    "stale_plan_revision",
                    "The live board or saved schematic changed; rerun dry run and apply its new plan revision."
                        .to_string(),
                    None,
                ));
                clear_changes(&mut plan);
                return default_capture(respond(&plan, "conflict"));
            }
            if plan.status == PlanStatus::Noop {
                if let Err(error) = client.check_staged_read("update_pcb_from_schematic") {
                    return Ok(sync_commit_failure(error, &ipc_board, &plan, options.limit, false));
                }
                return default_capture(sync_response(
                    &plan, "noop", hierarchy.len(), &options, &ipc_board,
                    if omissions { SyncExecution::Omitted } else { SyncExecution::Preview },
                ));
            }

            // An addition's rule areas go on the board's copper layers, as
            // KiCad keeps them when it saves the board (#1244).
            let copper_layers = if copper_layers == 0 && adds_rule_areas(&plan, &prepared) {
                client
                    .get_enabled_layers_in(snapshot.document.clone())
                    .map_err(planning_read_error)?
                    .copper_layer_count
            } else {
                copper_layers
            };
            let (creates, updates) = build_mutation_items(
                &plan,
                &prepared,
                &replacements,
                copper_layers,
                &snapshot,
                carried,
            )?;
            let deletions = planned_deletions(&plan);
            let copper_updates = copper_net_updates(&plan, &snapshot)?;
            // What we are about to send, so the board can be held to it.
            let expected = footprint_shapes(creates.iter().chain(updates.iter()));
            let open_polygons = references_with_open_polygons(creates.iter().chain(updates.iter()));
            let mut update_started = false;
            let commit = client.run_commit_recovering_checked_in(snapshot.document.clone(), "Update PCB from saved schematic", |client| {
                update_started = true;
                create_sync_items_in(client, &snapshot.document, &creates)?;
                client.update_items_in(snapshot.document.clone(), updates)?;
                // After the footprints, whose pads bring any new net onto the
                // board; KiCad's Update PCB moves them after the pads too
                // (#862).
                if !copper_updates.is_empty() {
                    client.update_items_in(snapshot.document.clone(), copper_updates)?;
                }
                // In the same commit, after the updates, as KiCad's Update PCB
                // removes unused footprints last (#861).
                client.delete_items_in(
                    snapshot.document.clone(),
                    deletions.iter().map(|footprint| footprint.kiid.clone()).collect(),
                )?;
                Ok(())
            });
            if let Err(error) = commit {
                // Only before the update starts: after it, the refusal's
                // "did not begin" would be wrong in the uncertain reason.
                let error = match unready_refusal(&error, "did not begin its commit") {
                    Some(refusal) if !update_started => error.context(refusal),
                    _ => error,
                };
                return Ok(sync_commit_failure(
                    error,
                    &ipc_board,
                    &plan,
                    options.limit,
                    update_started,
                ));
            }
            // The commit sent them, so this holds whatever a readback finds.
            if !open_polygons.is_empty() {
                plan.diagnostics.push(reopen_for_drc(open_polygons));
            }
            // The commit stands whatever a readback finds, so one that cannot
            // finish is reported on the applied response with `is_error`, never
            // as a refusal, as `acknowledged_apply_unchecked` is.
            let mut unchecked = false;
            let mut differs = omissions;
            let footprints = if expected.is_empty() && deletions.is_empty() {
                Ok(Vec::new())
            } else {
                client.get_footprints_verified_in(snapshot.document.clone())
            };
            match &footprints {
                Ok(items) => {
                    let readback = verify_board_matches_what_was_sent(
                        items, &expected, design.root_sheet_uuid.as_deref(),
                    );
                    differs |= !readback.differences.is_empty();
                    if !readback.uncertain.is_empty() {
                        unchecked = true;
                        plan.diagnostics.push(readback_unchecked(
                            "the footprints it sent",
                            &anyhow::anyhow!(readback.uncertain.join("; ")),
                        ));
                    }
                    for change in &plan.changes {
                        match change {
                            PlannedChange::Add { reference, .. } if readback.verified.contains(reference.as_str()) => {
                                plan.counts.added.applied += 1;
                            }
                            PlannedChange::Update { kiid, reference, pad_nets, .. }
                                if readback.verified.contains(reference.as_str()) => {
                                plan.counts.updated.applied += 1;
                                if let Some(before) = snapshot.state.footprints.iter().find(|footprint| &footprint.kiid == kiid) {
                                    plan.counts.pads_reassigned.applied += changed_pad_count(pad_nets, &before.pad_nets);
                                }
                            }
                            _ => {}
                        }
                    }
                    for detail in readback.differences {
                        plan.diagnostics.push(conflict(
                            "board_readback_differs",
                            format!(
                                "the board KiCad wrote differs from what was sent: {detail}. \
                                 Check the footprint before relying on it."
                            ),
                            None,
                        ));
                    }
                }
                Err(error) if !expected.is_empty() => {
                    unchecked = true;
                    plan.diagnostics.push(readback_unchecked("the footprints it sent", error));
                }
                Err(_) => {}
            }
            plan.counts.board_only_preserved.applied =
                plan.counts.board_only_preserved.planned;
            plan.counts.skipped_by_flag.applied = plan.counts.skipped_by_flag.planned;
            plan.counts.unassigned_footprint.applied = plan.counts.unassigned_footprint.planned;
            plan.counts.skipped_footprint.applied = plan.counts.skipped_footprint.planned;
            // KiCad before 10.0.7 answers a delete without per-item results
            // (10.0.7 added them, KiCad 77e2d53da2, and `delete_items_in`
            // checks them), so the board is read back to show each footprint
            // is gone. One KiCad still lists is counted and listed as kept.
            match footprints.as_ref().map_err(|error| anyhow::anyhow!("{error:#}"))
                .and_then(|items| footprints_still_on_board(items, &deletions))
            {
                Ok(kept) => {
                    plan.counts.deleted.applied = plan.counts.deleted.planned - kept.len();
                    differs |= !kept.is_empty();
                    for footprint in kept {
                        plan.diagnostics.push(conflict(
                            "board_readback_differs",
                            format!(
                                "{} ({}) is still on the board after the sync asked KiCad to \
                                 delete it; it is counted and listed as kept.",
                                footprint.reference, footprint.kiid
                            ),
                            Some(&footprint.reference),
                        ));
                        plan.counts.board_only_preserved.applied += 1;
                        plan.without_symbols.push(footprint);
                    }
                }
                Err(error) if !deletions.is_empty() => {
                    unchecked = true;
                    plan.diagnostics.push(readback_unchecked(
                        "which planned footprints were deleted; deletion coverage is unverified",
                        &error,
                    ));
                }
                Err(_) => {}
            }
            // Each moved item is read back, and one KiCad left on another net
            // is counted as not moved (#862, #1249).
            let check_acknowledged_copper = plan.diagnostics.iter()
                .any(|note| note.code == "routed_pad_net_change_acknowledged");
            if !check_acknowledged_copper && plan.copper_net_changes.is_empty() {
                return default_capture(applied_response(&plan, hierarchy.len(), &options, &ipc_board, unchecked, differs, false));
            }
            let observed_copper = read_copper_items(client, &snapshot.document);
            let observed_tracks = read_tracks(client, &snapshot.document).map(|(tracks, _)| tracks);
            for moved in &plan.copper_net_changes {
                let (kind, listed) = match (moved.kind, &observed_copper, &observed_tracks) {
                    (CopperKind::Zone, Ok(copper), _)
                        if copper.unreadable_zones.contains(&moved.kiid) =>
                    {
                        unchecked = true;
                        let mut note = readback_unchecked(
                            "the vias and zones it moved",
                            &anyhow::anyhow!("the copper zone {} has no readable net", moved.kiid),
                        );
                        note.kiid = Some(moved.kiid.clone());
                        plan.diagnostics.push(note);
                        continue;
                    }
                    (CopperKind::Via, Ok(copper), _) => ("via", &copper.entries),
                    (CopperKind::Zone, Ok(copper), _) => ("copper zone", &copper.entries),
                    (CopperKind::Track, _, Ok(tracks)) => ("track", tracks),
                    (CopperKind::Arc, _, Ok(tracks)) => ("arc", tracks),
                    // A read that failed is reported once, below.
                    _ => continue,
                };
                let observed = listed
                    .iter()
                    .find(|item| item.kind == moved.kind && item.kiid == moved.kiid);
                if observed.is_some_and(|item| item.net == moved.to) {
                    plan.counts.copper_net_changes.applied += 1;
                    continue;
                }
                differs = true;
                let detail = observed.map_or_else(
                    || "is missing from the board readback".to_string(),
                    |item| format!("reads back on '{}'", item.net),
                );
                let mut note = conflict(
                    "board_readback_differs",
                    format!(
                        "the {kind} {} {detail} after the sync asked KiCad to move it to '{}'; \
                         it is counted as not moved.",
                        moved.kiid, moved.to
                    ),
                    None,
                );
                note.kiid = Some(moved.kiid.clone());
                plan.diagnostics.push(note);
            }
            let failed_reads = [
                (observed_copper.as_ref().err(), [CopperKind::Via, CopperKind::Zone], "the vias and zones it moved"),
                (observed_tracks.as_ref().err(), [CopperKind::Track, CopperKind::Arc], "the tracks and arcs it moved"),
            ];
            for (error, kinds, what) in failed_reads {
                if let Some(error) = error.filter(|_| {
                    plan.copper_net_changes.iter().any(|moved| kinds.contains(&moved.kind))
                }) {
                    unchecked = true;
                    plan.diagnostics.push(readback_unchecked(what, error));
                }
            }
            // Checked only when an acknowledged change is still planned: one
            // whose part was skipped went with the part, so nothing was made
            // that this would report on.
            if !check_acknowledged_copper {
                return default_capture(applied_response(&plan, hierarchy.len(), &options, &ipc_board, unchecked, differs, false));
            }
            // The commit stands whatever this finds, so a check that cannot
            // finish is reported on the applied response, never as a refusal.
            // A note of its own when it cannot run, as `zone_pads_not_read`
            // (#1224).
            let connected_unchecked = |error: &anyhow::Error| conflict(
                "connected_copper_unchecked",
                format!(
                    "the apply could not check which copper stayed on a reassigned pad's old \
                     net: {error:#}"
                ),
                None,
            );
            let (routed_copper, route_issue) = match observed_copper.and_then(|copper| {
                let tracks = observed_tracks?;
                acknowledged_apply_evidence(&snapshot, &plan, &copper, &tracks)
                    .map(|routing| (routing, tracks, copper))
            }) {
                Ok((routing, tracks, copper)) => {
                    // The tally and DRC stand whatever this finds. Without
                    // the connected copper, noted in the plan, the tracks on
                    // departed nets are still named.
                    let connected = connected.unwrap_or_else(|| acknowledged_changes(&plan));
                    plan.diagnostics.extend(copper_left_on_old_nets(
                        &track_nets(&tracks), &copper.entries, connected, &design.net_names,
                    ));
                    (Some(routing), None)
                }
                Err(error) => {
                    // A pad that had no net leaves no old-net copper to check.
                    if !acknowledged_changes(&plan).is_empty() {
                        plan.diagnostics.push(connected_unchecked(&error));
                    }
                    (None, Some(format!("{error:#}")))
                }
            };
            let (drc, drc_issue) = match acknowledged_apply_drc(
                client, &snapshot.document, &runtime, &cli, &drc_board,
            ) {
                Ok((report, issue)) => (Some(report), issue),
                Err(error) => (None, Some(format!("{error:#}"))),
            };
            let drc_complete = drc_issue.is_none();
            plan.acknowledged_apply = Some(AcknowledgedApply {
                routed_copper,
                drc,
                drc_complete,
            });
            let check_issues = route_issue.into_iter().chain(drc_issue).collect::<Vec<_>>();
            if !check_issues.is_empty() {
                let reason = check_issues.join("; ");
                plan.diagnostics.push(conflict(
                    "acknowledged_apply_unchecked",
                    format!(
                        "the commit was applied, but its copper or DRC check is incomplete: \
                         {reason}. Do not apply this plan again; check the board \
                         with run_drc and sync_live_board."
                    ),
                    None,
                ));
            }
            default_capture(applied_response(&plan, hierarchy.len(), &options, &ipc_board, unchecked, differs, !check_issues.is_empty()))
        },
    )
    .await?;

    Ok(match result {
        BoardWrite::Ipc((result, capture)) => {
            capture.apply_to_current_call();
            result
        }
        BoardWrite::File(reason) => {
            let message = format!(
                "{} update_pcb_from_schematic is live-IPC-only and never edits the board file \
                 directly. Open the requested board in KiCad and retry.",
                reason.premise()
            );
            let error = crate::mcp::error::ToolErrorKind::EditorUnavailable {
                editor: "pcb".to_string(),
                reason: reason.premise(),
            };
            refused(outcome::extend(
                conflict_result(message),
                json!({ "error": error }),
            ))
        }
        BoardWrite::Refused(result) => {
            let message = result
                .content
                .into_iter()
                .find_map(|content| match content {
                    ToolContent::Text { text } => Some(sync_board_gate_refusal(text)),
                    _ => None,
                })
                .unwrap_or_else(|| conflict_result("KiCad refused the sync request".to_string()));
            refused(message)
        }
    })
}

/// The sync's refusal for what the board gate refused. A refusal the gate
/// classified keeps its `error` and `recovery`; a read whose reply was lost
/// or that failed unclassified stays kindless and is reported.
fn sync_board_gate_refusal(text: String) -> CallToolResult {
    let Ok(body) = serde_json::from_str::<Value>(&text) else {
        return conflict_result(text);
    };
    // KiCad answered the board binding (`GetOpenDocuments`) with a status that
    // says it cannot take requests yet. Only the gate's own refusal of that
    // carries KiCad's message; the sync's refusals (`unready_refusal`) do not.
    if let Some(status) = body["recovery"]["evidence"]["status"]
        .as_str()
        .filter(|status| UNREADY_STATUSES.contains(status))
        && let Some(reason) = body["recovery"]["evidence"]["message"].as_str()
    {
        let (cause, advice) = unready(status);
        let mut refusal = copperpour_ipc::PreflightRefusal::check_failed(format!(
            "{cause}, so the sync could not identify the open board: {reason}. {advice}"
        ));
        refusal.kicad_status = Some(status.to_string());
        return ipc_preflight_refusal(refusal);
    }
    let message = match body["error"]["kind"].as_str() {
        // The commit result is handled inside the bound operation. An
        // outcome-unknown refusal from the gate therefore describes a read.
        Some("ipc_outcome_unknown") => {
            ToolFailureCapture::ReportDiagnostic.apply_to_current_call();
            let reason = body["error"]["reason"].as_str().unwrap_or_default();
            let reason = reason.replace(
                copperpour_ipc::client::IpcOutcomeUnknown::MUTATION_RETRY_ADVICE,
                "",
            );
            format!(
                "KiCad did not return a usable reply to identify the open board. \
                 No edits were sent. {reason}"
            )
        }
        Some("handler_error") => {
            ToolFailureCapture::ReportDiagnostic.apply_to_current_call();
            body["message"].as_str().map_or(text, str::to_owned)
        }
        // The gate words a refusal as an unwritten edit; the sync's own
        // refusal (`unready_refusal`) is worded for a dry run too.
        Some("plan_blocked") => {
            let reason = body["error"]["reasons"][0].as_str().unwrap_or_default();
            return classified_refusal(reason.to_string(), &body);
        }
        Some(_) => {
            let message = body["message"].as_str().map_or(text, str::to_owned);
            return classified_refusal(message, &body);
        }
        None => text,
    };
    conflict_result(message)
}

/// The refusal before any plan with the `error` and `recovery` of `typed`,
/// the result that classified it.
fn classified_refusal(message: String, typed: &Value) -> CallToolResult {
    let classified = ["error", "recovery"]
        .into_iter()
        .filter_map(|key| Some((key.to_string(), typed.get(key)?.clone())))
        .collect();
    outcome::extend(conflict_result(message), Value::Object(classified))
}

fn sync_preflight_kind(
    refusal: &copperpour_ipc::PreflightRefusal,
) -> crate::mcp::error::ToolErrorKind {
    super::pcb_board::preflight_refusal_kind(SYNC_TOOL, refusal, |_, field| field.to_string())
}

/// The sync's refusal for a [`copperpour_ipc::PreflightRefusal`]: Copperpour
/// stopped before any edit, with KiCad's status as recovery evidence when
/// KiCad's answer is why.
fn ipc_preflight_refusal(refusal: copperpour_ipc::PreflightRefusal) -> CallToolResult {
    let mut fields = json!({ "error": sync_preflight_kind(&refusal) });
    if refusal.kicad_status.is_some() {
        fields["recovery"] = json!(super::ipc_recovery::for_preflight_refusal(&refusal));
    }
    outcome::extend(conflict_result(refusal.reason), fields)
}

/// How many planned changes a response lists, and where the whole response
/// goes (#69).
struct ResponseOptions {
    limit: usize,
    output: Option<PathBuf>,
}

impl Default for ResponseOptions {
    fn default() -> Self {
        Self {
            limit: Self::DEFAULT_LIMIT,
            output: None,
        }
    }
}

impl ResponseOptions {
    /// As many as `run_drc` lists violations when no `limit` is named.
    const DEFAULT_LIMIT: usize = 50;

    fn from_args(args: &serde_json::Value) -> Self {
        Self {
            // The schema holds `limit` to a non-negative integer, which JSON
            // may also write as `2.0`. A float casts to `usize` saturating.
            limit: args["limit"]
                .as_f64()
                .map_or(Self::DEFAULT_LIMIT, |limit| limit as usize),
            output: args["output"].as_str().map(PathBuf::from),
        }
    }
}

/// The sync's response, in the order a caller reads it: the verdict, the
/// plan revision and the counts first, the planned changes last (#69).
/// `json!` sorts its keys, which put `status` and `plan_revision` after every
/// change.
#[derive(Clone, Serialize)]
struct SyncResponse<'a> {
    /// With `error`, only on a plan refused before any edit.
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<crate::mcp::error::ToolErrorKind>,
    status: &'a str,
    plan_revision: &'a str,
    outcome: Value,
    coverage: serde_json::Value,
    /// `changes` holds the first `changes_shown` of `changes_count` planned
    /// changes, as `run_drc` reports `shown` and `truncated` beside its list.
    changes_count: usize,
    changes_shown: usize,
    changes_truncated: bool,
    /// What added footprints were staged beside: the live board as KiCad
    /// measured it, with the classes it would not list (#688). Null only when
    /// the plan never reached the board.
    staging: Option<serde_json::Value>,
    undo: Option<&'static str>,
    /// After an apply that took acknowledged net changes, each net they name
    /// with its routed copper before the commit and as KiCad reads it back
    /// after (#38). Absent from every other response.
    #[serde(skip_serializing_if = "Option::is_none")]
    routed_copper: Option<&'a [RoutedCopper]>,
    /// After such an apply, kicad-cli's DRC of the board KiCad then holds,
    /// under the project's rules (#38). Absent from every other response.
    #[serde(skip_serializing_if = "Option::is_none")]
    drc: Option<&'a serde_json::Value>,
    diagnostics: Cow<'a, [SyncDiagnostic]>,
    /// Schematic components with no footprint: reported per part with what
    /// the board holds for them, never planned and never fatal (#507). A
    /// collection takes a plural noun (docs/NAMING_CONVENTIONS.md); the
    /// `coverage` entry beside it is a count category and stays singular.
    unassigned_footprints: &'a [UnassignedFootprint],
    /// Parts the preflight left out, each with the diagnostic that says why;
    /// every other part is synced. Counted in `coverage.skipped_footprint`.
    skipped_footprints: &'a [SyncDiagnostic],
    /// Board footprints no symbol matched, without the board-only attribute,
    /// that the plan keeps (#861); counted in `coverage.board_only_preserved`
    /// with the board-only ones. `delete_footprints_without_symbols` plans
    /// the unlocked ones as `delete` changes instead.
    footprints_without_symbols: &'a [FootprintWithoutSymbol],
    /// The vias and copper zones the plan moves off nets that leave the
    /// schematic, as KiCad's Update PCB moves them (#862); counted in
    /// `coverage.copper_net_changes`.
    copper_net_changes: &'a [CopperNetChange],
    /// Bounded as rendered only: `plan.changes` stays whole, since the plan
    /// revision hashes it and the apply sends it.
    changes: &'a [PlannedChange],
}

impl<'a> SyncResponse<'a> {
    fn new(
        plan: &'a SyncPlan,
        status: &'a str,
        hierarchy_files: usize,
        applied: bool,
        limit: usize,
    ) -> Self {
        let changes = BoundedList::new(&plan.changes, limit);
        Self {
            message: plan
                .blocked
                .as_ref()
                .map(|blocked| blocked.message.as_str()),
            error: plan.blocked.as_ref().map(|blocked| {
                crate::mcp::error::ToolErrorKind::PlanBlocked {
                    operation: "update_pcb_from_schematic".to_string(),
                    reasons: blocked.reasons.clone(),
                }
            }),
            status,
            plan_revision: &plan.plan_revision,
            outcome: Value::Null,
            changes_count: changes.count,
            changes_shown: changes.shown,
            changes_truncated: changes.truncated,
            changes: changes.items,
            coverage: serde_json::json!({
                "source": "saved_schematic_hierarchy",
                "hierarchy_files": hierarchy_files,
                "transport": "live_kicad_ipc",
                "atomicity": "single_kicad_undo_commit",
                "footprints_added": plan.counts.added,
                "footprints_updated": plan.counts.updated,
                "pads_reassigned": plan.counts.pads_reassigned,
                "board_only_preserved": plan.counts.board_only_preserved,
                "skipped_by_flag": plan.counts.skipped_by_flag,
                "unassigned_footprint": plan.counts.unassigned_footprint,
                "skipped_footprint": plan.counts.skipped_footprint,
                "footprints_deleted": plan.counts.deleted,
                "copper_net_changes": plan.counts.copper_net_changes,
                "conflicts": plan.counts.conflicts
            }),
            staging: plan.staging.as_ref().map(StagingEvidence::json),
            undo: applied.then_some("Ctrl-Z reverses the whole schematic-to-PCB update."),
            routed_copper: plan
                .acknowledged_apply
                .as_ref()
                .and_then(|apply| apply.routed_copper.as_deref()),
            drc: plan
                .acknowledged_apply
                .as_ref()
                .and_then(|apply| apply.drc.as_ref()),
            diagnostics: Cow::Borrowed(&plan.diagnostics),
            unassigned_footprints: &plan.unassigned,
            skipped_footprints: &plan.skipped,
            footprints_without_symbols: &plan.without_symbols,
            copper_net_changes: &plan.copper_net_changes,
        }
    }
}

#[derive(Clone, Copy)]
enum SyncExecution {
    Preview,
    Omitted,
    Applied {
        readback_unchecked: bool,
        differs: bool,
        checks_incomplete: bool,
    },
}

const SYNC_LIVE_SOURCE: &str = "saved_schematic_hierarchy_and_live_editor";
const SYNC_TOOL: &str = "update_pcb_from_schematic";

impl SyncExecution {
    fn outcome(self, board: &Path, plan: &SyncPlan, status: &str, report: Option<bool>) -> Value {
        let report_requested = usize::from(report.is_some());
        let report_completed = usize::from(report == Some(true));
        let (state, requested, completed, retry) = match self {
            Self::Preview => {
                let ready = status != "conflict";
                let complete = ready && report != Some(false);
                (
                    if complete {
                        OutcomeStatus::Complete
                    } else {
                        OutcomeStatus::Failed
                    },
                    1 + report_requested,
                    usize::from(ready) + report_completed,
                    (!complete).then(outcome::retry_whole_request),
                )
            }
            Self::Omitted => (
                OutcomeStatus::Failed,
                1 + report_requested,
                report_completed,
                Some(outcome::retry_whole_request()),
            ),
            Self::Applied {
                readback_unchecked,
                differs,
                checks_incomplete: _,
            } => {
                let checks = plan.acknowledged_apply.as_ref();
                let drc_requested = usize::from(checks.is_some());
                let drc_complete = checks.is_some_and(|apply| apply.drc_complete);
                let routing_complete = checks.is_none_or(|apply| apply.routed_copper.is_some());
                let readback_complete = !readback_unchecked && !differs && routing_complete;
                let state = if readback_unchecked {
                    OutcomeStatus::Uncertain
                } else if readback_complete
                    && usize::from(drc_complete) == drc_requested
                    && report != Some(false)
                {
                    OutcomeStatus::Complete
                } else {
                    OutcomeStatus::Partial
                };
                let retry = (state != OutcomeStatus::Complete).then(outcome::inspect_before_retry);
                (
                    state,
                    2 + drc_requested + report_requested,
                    1 + usize::from(readback_complete)
                        + usize::from(drc_complete)
                        + report_completed,
                    retry,
                )
            }
        };
        outcome::summary(
            state,
            board.display().to_string(),
            SYNC_LIVE_SOURCE,
            requested,
            completed,
            requested - completed,
            retry,
        )
    }

    fn has_error(self) -> bool {
        matches!(
            self,
            Self::Applied {
                readback_unchecked: true,
                ..
            } | Self::Applied {
                checks_incomplete: true,
                ..
            }
        )
    }
}

fn sync_response(
    plan: &SyncPlan,
    status: &str,
    hierarchy_files: usize,
    options: &ResponseOptions,
    board: &Path,
    execution: SyncExecution,
) -> CallToolResult {
    let applied = matches!(execution, SyncExecution::Applied { .. });
    let mut response = SyncResponse::new(plan, status, hierarchy_files, applied, options.limit);
    response.outcome =
        execution.outcome(board, plan, status, options.output.as_ref().map(|_| true));
    let result_with_error = |response: &SyncResponse<'_>, is_error: bool| {
        let mut result = CallToolResult::json(response);
        // A plan refused before any edit is a typed error (#1199).
        result.is_error = is_error || plan.blocked.is_some();
        result
    };
    let Some(output) = &options.output else {
        return result_with_error(&response, execution.has_error());
    };
    let whole = SyncResponse {
        changes: &plan.changes,
        changes_shown: response.changes_count,
        changes_truncated: false,
        ..response.clone()
    };
    let written = serde_json::to_string_pretty(&whole)
        .map_err(anyhow::Error::from)
        .and_then(|text| super::drc::write_report_blocking(output, &text));
    let Err(error) = written else {
        return result_with_error(&response, execution.has_error());
    };
    let reason = format!(
        "the full response was not written to {}: {error:#}",
        output.display()
    );
    // As `run_drc` answers a report it could not write: with nothing applied
    // the call fails and can be repeated; after an apply it fails carrying the
    // applied response, so the commit is not repeated blindly.
    let failed_outcome = execution.outcome(board, plan, status, Some(false));
    if !applied {
        return outcome::attach(
            CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::HandlerError { reason },
                "Nothing was applied. Choose a writable output path and run the sync again.",
            ),
            failed_outcome,
        );
    }
    response.diagnostics.to_mut().push(conflict(
        "output_not_written",
        format!("{reason}. The commit was applied; do not apply this plan again."),
        None,
    ));
    response.outcome = failed_outcome;
    result_with_error(&response, true)
}

/// A lost or malformed reply to a planning read says nothing about a mutation:
/// sync has not sent one. Keep the command and cause without write recovery advice.
/// KiCad answering that it cannot take requests is a refusal before any edit
/// (`unready_refusal`).
fn planning_read_error(error: anyhow::Error) -> anyhow::Error {
    if let Some(reply) = error.downcast_ref::<copperpour_ipc::client::IpcOutcomeUnknown>() {
        anyhow::anyhow!("{}", reply.read_failure())
    } else if let Some(refusal) =
        unready_refusal(&error, "could not read the live board for planning")
    {
        error.context(refusal)
    } else {
        error
    }
}

/// KiCad's answer that it cannot take requests now, as a refusal: KiCad did
/// nothing with the command.
fn unready_refusal(error: &anyhow::Error, what: &str) -> Option<copperpour_ipc::PreflightRefusal> {
    let status = copperpour_ipc::client::ApiStatusError::from_error(error)?;
    UNREADY_STATUSES
        .contains(&status.code_name.as_str())
        .then(|| {
            let (cause, advice) = unready(&status.code_name);
            let mut refusal = copperpour_ipc::PreflightRefusal::check_incomplete(
                format!("{cause}, so the sync {what}"),
                error,
            );
            refusal.reason = format!("{}. {advice}", refusal.reason);
            refusal
        })
}

fn sync_refused(result: CallToolResult, board: &Path, source: &str) -> CallToolResult {
    outcome::attach(
        result,
        outcome::summary(
            OutcomeStatus::Failed,
            board.display().to_string(),
            source,
            1,
            0,
            1,
            Some(outcome::retry_whole_request()),
        ),
    )
}

fn sync_commit_failure(
    error: anyhow::Error,
    board: &Path,
    plan: &SyncPlan,
    limit: usize,
    update_started: bool,
) -> (CallToolResult, ToolFailureCapture) {
    use copperpour_ipc::IpcFailure;
    use copperpour_ipc::client::ItemRejectionRollback;
    let blocked = error.is::<copperpour_ipc::client::CommitBlocked>();
    let failure = IpcFailure::from_error(error);
    let (result, status, capture) = match failure {
        IpcFailure::Uncertain(_) if blocked => (
            crate::tools::ipc_failure_result(failure),
            OutcomeStatus::Uncertain,
            ToolFailureCapture::Default,
        ),
        IpcFailure::Uncertain(_)
        | IpcFailure::ItemRejected {
            rollback: ItemRejectionRollback::Unconfirmed,
            ..
        } => (
            crate::tools::ipc_failure_result(failure),
            OutcomeStatus::Uncertain,
            ToolFailureCapture::ReportUncertain,
        ),
        IpcFailure::ItemRejected { .. } => (
            crate::tools::ipc_failure_result(failure),
            OutcomeStatus::Uncertain,
            ToolFailureCapture::Default,
        ),
        IpcFailure::Recovered(_) => (
            crate::tools::ipc_failure_result(failure),
            OutcomeStatus::Failed,
            ToolFailureCapture::Default,
        ),
        // KiCad refused a command of the commit as busy or not ready and
        // acknowledged the drop, so nothing of it stands (#1282).
        IpcFailure::Rejected {
            message,
            status: Some(status),
        } if UNREADY_STATUSES.contains(&status.as_str()) => {
            let (cause, advice) = unready(&status);
            let mut refusal = copperpour_ipc::PreflightRefusal::check_failed(format!(
                "{cause} ({status}), so the sync was not applied: {message}. {advice}"
            ));
            refusal.kicad_status = Some(status);
            return (
                sync_refused(ipc_preflight_refusal(refusal), board, SYNC_LIVE_SOURCE),
                ToolFailureCapture::Default,
            );
        }
        // Copperpour refused before sending the update, and KiCad acknowledged
        // the drop, so nothing of the commit stands (#1899).
        IpcFailure::Preflight(refusal) => {
            return (
                sync_refused(ipc_preflight_refusal(refusal), board, SYNC_LIVE_SOURCE),
                ToolFailureCapture::Default,
            );
        }
        _ if update_started => (
            crate::tools::ipc_uncertain_result(failure.message()),
            OutcomeStatus::Uncertain,
            ToolFailureCapture::ReportUncertain,
        ),
        _ => {
            return (
                sync_refused(
                    conflict_result(failure.message().to_string()),
                    board,
                    SYNC_LIVE_SOURCE,
                ),
                ToolFailureCapture::Default,
            );
        }
    };
    let targets = BoundedList::new(&plan.changes, limit);
    let result = outcome::extend(
        result,
        json!({
            "plan_revision": plan.plan_revision,
            "update_started": update_started,
            "changes": targets.items,
            "changes_count": targets.count,
            "changes_shown": targets.shown,
            "changes_truncated": targets.truncated,
            "copper_net_changes": plan.copper_net_changes,
        }),
    );
    let result = outcome::attach(
        result,
        outcome::summary(
            status,
            board.display().to_string(),
            SYNC_LIVE_SOURCE,
            1,
            0,
            1,
            Some(outcome::inspect_before_retry()),
        ),
    );
    (result, capture)
}

/// A preflight failure of the saved schematic or its netlist. One that the
/// design causes carries its `error` kind and is not reported; any other
/// stays a kindless conflict, which dispatch reports as `handler_error`.
fn preflight_refusal(stage: &str, error: anyhow::Error) -> CallToolResult {
    let result = conflict_result(format!("{stage}: {error:#}"));
    match error.downcast_ref::<netlist::DesignRefusal>() {
        Some(refusal) => outcome::extend(result, json!({ "error": refusal.kind })),
        None => result,
    }
}

/// A refusal before any plan exists: the saved hierarchy, the netlist export
/// or the IPC preflight failed. Its one diagnostic is built by `conflict`, the
/// constructor every planned diagnostic uses, so a caller reads the same
/// fields whichever stage refused.
fn conflict_result(message: String) -> CallToolResult {
    let value = serde_json::json!({
        "status": "conflict",
        "coverage": {
            "transport": "live_kicad_ipc",
            "footprints_added": CountPair::default(),
            "footprints_updated": CountPair::default(),
            "pads_reassigned": CountPair::default(),
            "board_only_preserved": CountPair::default(),
            "skipped_by_flag": CountPair::default(),
            "unassigned_footprint": CountPair::default(),
            "skipped_footprint": CountPair::default(),
            "footprints_deleted": CountPair::default(),
            "copper_net_changes": CountPair::default(),
            "conflicts": CountPair { planned: 1, applied: 0 }
        },
        "diagnostics": [conflict("preflight_conflict", message, None)]
    });
    CallToolResult {
        content: vec![ToolContent::Text {
            text: value.to_string(),
        }],
        is_error: true,
    }
}

/// The applied response, an error when a readback after the commit could not
/// finish.
fn applied_response(
    plan: &SyncPlan,
    hierarchy_files: usize,
    options: &ResponseOptions,
    board: &Path,
    readback_unchecked: bool,
    differs: bool,
    checks_incomplete: bool,
) -> CallToolResult {
    sync_response(
        plan,
        "applied",
        hierarchy_files,
        options,
        board,
        SyncExecution::Applied {
            readback_unchecked,
            differs,
            checks_incomplete,
        },
    )
}

/// The note for a readback after the commit that failed: the commit stands.
fn readback_unchecked(what: &str, error: &anyhow::Error) -> SyncDiagnostic {
    conflict(
        "apply_readback_unchecked",
        format!(
            "the commit was applied, but reading back {what} failed: {error:#}. Do not apply \
             this plan again; check the board with a new dry run, or run_drc with \
             sync_live_board."
        ),
        None,
    )
}

/// The note for the footprints the commit sent with a polygon KiCad holds
/// open until the board is saved and reopened (#949). `reference` keeps its
/// single-part meaning, as in `footprint_conflict`.
fn reopen_for_drc(references: Vec<String>) -> SyncDiagnostic {
    let single = (references.len() == 1).then(|| references[0].clone());
    let mut note = conflict(
        crate::tools::pcb_footprint_update::REOPEN_FOR_DRC,
        crate::tools::pcb_footprint_update::reopen_for_drc_message(references.len()),
        single.as_deref(),
    );
    note.references = references;
    note
}
