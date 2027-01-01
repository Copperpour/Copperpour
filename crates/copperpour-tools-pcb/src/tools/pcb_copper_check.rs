//! The copper check `set_component_placements`, `move_component`,
//! `rotate_component`, `align_components` and `flip_component` run on a live
//! board before they move anything (#96, #261).
//!
//! KiCad gives a via the net of the copper it lands on, and a pad dropped on
//! another net's track shorts it; neither shows up as an error on the move,
//! and DRC cannot see the re-netted via at all. So before the commit this asks
//! KiCad for each moved footprint's pad outlines on every copper layer the pad
//! has copper on, carries them to the planned pose with the placement's own
//! transforms ([`placement_xforms`]), and tests them against every via, track
//! and arc of another net on the same layer. Only overlap counts (distance
//! zero or less): it is not a clearance check, and zones and the pads of other
//! footprints, including others in the same batch, are not tested.
//!
//! A flip mirrors each pad's outline top to bottom about the footprint's
//! anchor, as KiCad's `FlipItems` does, and tests it on the layer the flip
//! moves that copper to.
//!
//! `transform_pcb_items` moves vias, tracks and arcs with the footprints
//! (#652), so [`check_live_with_copper`] also tests the pads of the footprints
//! that stay against that copper where it is planned to go.
//!
//! `apply_copper` plans tracks, arcs and vias that are not on the board yet (#1699):
//! [`check_planned`] tests each against the same pad outlines of other nets on
//! its layers, and against the vias, tracks and arcs of other nets, less those
//! the same commit removes. Again only contact counts: not clearance, holes,
//! zones or rule areas, and the items of one batch are not tested against each
//! other.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::tools::pcb_components::FootprintLocks;
use anyhow::Context;
use copperpour_ipc::builders::{any_is, is_copper_layer, mm_to_nm, nm_to_mm, vec2};
use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::transform::{Xform, placement_xforms, transform_polygon};
use copperpour_ipc::{PreflightCause, PreflightRefusal};
pub(crate) use copperpour_sexp::geometry::segment_distance;
use copperpour_sexp::layers::{CopperStack, flip_layer};
use kiapi::board::types::BoardLayer;
use kiapi::common::types::{DocumentSpecifier, KiCadObjectType as Kot, Kiid, Vector2};
use prost::Message;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashSet;

/// Arcs are flattened into chords no further than this from the arc, and the
/// test widens by the same distance wherever it flattened one, so a chord
/// never hides an overlap the arc has. KiCad's own pad outlines are
/// approximated to 5 µm by default.
pub(crate) const ARC_CHORD_ERROR_NM: f64 = 100.0;

/// Float rounding allowance, below KiCad's 1 nm grid: a gap of a whole
/// nanometre is never read as touching.
const TOUCH_TOLERANCE_NM: f64 = 0.5;

/// The schema description of the `dry_run` argument the placement tools share.
pub(crate) const DRY_RUN_DESCRIPTION: &str = "Report the copper check and each footprint's current and target pose without moving \
     anything. Default false.";

/// The schema description of the `allow_copper_conflicts` argument.
pub(crate) const ALLOW_COPPER_CONFLICTS_DESCRIPTION: &str = "Apply even when a moved pad would overlap a via, track or arc of another net, for a caller \
     that removes that copper next. The conflicts are still reported. This cannot override an \
     incomplete check: a missing or unreadable inventory or an outline missing a centred pad \
     blocks even a preview (plan_blocked). The outline test cannot detect stale outlines for \
     off-centre pads. Default false.";

/// Why the closed-file path reports the check as not run.
const NO_LIVE_BOARD_DETAIL: &str = "No live KiCad holds this board. The copper check needs KiCad's own pad shapes over IPC, so \
     it did not run on the saved file: a pad may land on another net's via or track unreported.";

/// Options for preflight and apply.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CheckOptions {
    pub(crate) locks: FootprintLocks,
    pub(crate) dry_run: bool,
    pub(crate) allow_copper_conflicts: bool,
}

impl CheckOptions {
    /// Both options default to false when omitted or `null`; any other
    /// non-boolean is refused naming the field, never read as false.
    pub(crate) fn from_args(args: &Value) -> Result<Self, CallToolResult> {
        Ok(Self {
            locks: FootprintLocks::Include,
            dry_run: optional_bool(args, "dry_run")?,
            allow_copper_conflicts: optional_bool(args, "allow_copper_conflicts")?,
        })
    }
}

fn optional_bool(args: &Value, key: &str) -> Result<bool, CallToolResult> {
    match &args[key] {
        Value::Null => Ok(false),
        Value::Bool(value) => Ok(*value),
        _ => Err(crate::tools::invalid_arg(key, "must be a boolean")),
    }
}

/// A requested pose change, before it is resolved against what KiCad holds.
#[derive(Clone, Debug)]
pub(crate) enum PoseRequest {
    /// `move_component`: a new position, the held rotation kept.
    Move {
        reference: String,
        x_mm: f64,
        y_mm: f64,
    },
    /// `rotate_component`: a new rotation, the held position kept.
    Rotate {
        reference: String,
        rotation_deg: f64,
    },
    /// `set_component_placements`: both.
    Set(copperpour_ipc::types::IpcFootprintPlacement),
    /// `align_components`: Y (when `y`) or X set to `value_mm`, the other
    /// coordinate and the rotation held.
    Align {
        reference: String,
        y: bool,
        value_mm: f64,
    },
    /// `flip_component`: the footprint with `kiid` turned over to `layer`
    /// (F.Cu or B.Cu), its anchor held.
    Flip {
        reference: String,
        kiid: String,
        layer: BoardLayer,
    },
}

impl PoseRequest {
    fn reference(&self) -> &str {
        match self {
            Self::Move { reference, .. }
            | Self::Rotate { reference, .. }
            | Self::Align { reference, .. }
            | Self::Flip { reference, .. } => reference,
            Self::Set(placement) => &placement.reference,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    position: Vector2,
    rotation_deg: f64,
    /// The side, reported for a flip only.
    layer: Option<BoardLayer>,
}

impl Pose {
    fn held_by(footprint: &kiapi::board::types::FootprintInstance) -> Self {
        Self {
            position: footprint.position.unwrap_or_default(),
            rotation_deg: footprint
                .orientation
                .as_ref()
                .map(|angle| angle.value_degrees)
                .unwrap_or(0.0),
            layer: None,
        }
    }

    fn report(&self) -> Value {
        let mut report = json!({
            "x": nm_to_mm(self.position.x_nm),
            "y": nm_to_mm(self.position.y_nm),
            "rotation": self.rotation_deg,
        });
        if let Some(layer) = self.layer {
            report["layer"] = json!(layer_label(layer));
        }
        report
    }
}

/// One footprint's planned move: the pose KiCad holds it at, the pose the
/// placement would give it, and the transforms between them.
struct PlannedPose {
    reference: String,
    current: Pose,
    target: Pose,
    xforms: Vec<Xform>,
    /// For a flip: the anchor's y, which the outlines are mirrored about.
    mirror_about_y_nm: Option<i64>,
    pads: Vec<PadCopper>,
}

struct PadCopper {
    kiid: String,
    number: String,
    net: String,
    /// The copper layers the pad's own padstack lists (`PadStack.layers` as
    /// `GetItems` reports them). Empty when the pad carries no padstack to
    /// read them from, which leaves presence as the only evidence.
    copper_layers: Vec<BoardLayer>,
    /// Where KiCad holds the pad, and whether its copper is centred there
    /// (no shape offset on any layer), so its outline must cover it.
    position: Point,
    centred: bool,
}

/// A moved pad that would overlap copper of another net.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct CopperConflict {
    reference: String,
    pad: String,
    pad_net: String,
    layer: String,
    item_kind: &'static str,
    item_uuid: String,
    item_net: String,
}

impl CopperConflict {
    fn describe(&self) -> String {
        format!(
            "{} pad {} ({}) on {} overlaps {} {} ({})",
            self.reference,
            self.pad,
            net_label(&self.pad_net),
            self.layer,
            self.item_kind,
            self.item_uuid,
            net_label(&self.item_net)
        )
    }
}

fn net_label(net: &str) -> &str {
    if net.is_empty() { "no net" } else { net }
}

/// Vias, tracks and arcs that move with the footprints, as KiCad will hold
/// them once moved.
#[derive(Default)]
pub(crate) struct MovedCopper {
    pub(crate) vias: Vec<kiapi::board::types::Via>,
    pub(crate) tracks: Vec<kiapi::board::types::Track>,
    pub(crate) arcs: Vec<kiapi::board::types::Arc>,
}

impl MovedCopper {
    fn is_empty(&self) -> bool {
        self.vias.is_empty() && self.tracks.is_empty() && self.arcs.is_empty()
    }

    fn ids(&self) -> impl Iterator<Item = String> + '_ {
        let vias = self.vias.iter().map(|via| kiid(&via.id));
        let tracks = self.tracks.iter().map(|track| kiid(&track.id));
        vias.chain(tracks)
            .chain(self.arcs.iter().map(|arc| kiid(&arc.id)))
    }
}

/// What the check tested of the copper that moves: its counts, and how many
/// pads of the footprints that stay it was tested against.
struct MovedCoverage {
    via_count: usize,
    track_count: usize,
    arc_count: usize,
    staying_pad_count: usize,
}

/// What the check found, and what it read to find it.
pub(crate) struct PlacementCheck {
    poses: Vec<PlannedPose>,
    conflicts: Vec<CopperConflict>,
    pad_count: usize,
    layers: Vec<String>,
    via_count: usize,
    track_count: usize,
    arc_count: usize,
    moved: Option<MovedCoverage>,
}

impl PlacementCheck {
    fn has_conflicts(&self) -> bool {
        !self.conflicts.is_empty()
    }

    /// The `copper_check` object of a response, built from the check alone.
    pub(crate) fn report(&self) -> Value {
        let mut report = json!({
            "status": if self.has_conflicts() { "conflicts" } else { "clear" },
            "conflict_count": self.conflicts.len(),
            "conflicts": self.conflicts,
            "coverage": {
                "pad_count": self.pad_count,
                "layers": self.layers,
                "via_count": self.via_count,
                "track_count": self.track_count,
                "arc_count": self.arc_count,
            },
        });
        if let Some(moved) = &self.moved {
            let coverage = &mut report["coverage"];
            coverage["moved_via_count"] = json!(moved.via_count);
            coverage["moved_track_count"] = json!(moved.track_count);
            coverage["moved_arc_count"] = json!(moved.arc_count);
            coverage["staying_pad_count"] = json!(moved.staying_pad_count);
        }
        report
    }

    fn placements(&self) -> Vec<Value> {
        self.poses
            .iter()
            .map(|pose| {
                json!({
                    "reference": pose.reference,
                    "current": pose.current.report(),
                    "target": pose.target.report(),
                })
            })
            .collect()
    }

    /// Each conflict in words, as a refusal's reasons name it.
    pub(crate) fn conflict_reasons(&self) -> Vec<String> {
        self.conflicts
            .iter()
            .map(CopperConflict::describe)
            .collect()
    }

    /// The refusal for conflicts the caller did not allow. Nothing was sent
    /// to KiCad but reads, which is what makes `plan_blocked` honest.
    pub(crate) fn blocked_result(&self, operation: &str) -> CallToolResult {
        let reasons = self.conflict_reasons();
        let shown = reasons
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ");
        let more = match reasons.len() {
            0..=3 => String::new(),
            n => format!("; and {} more", n - 3),
        };
        let message = format!(
            "{operation} refused: {count} copper conflict{plural}: {shown}{more}. Nothing was \
             moved. A pad left on another net's copper shorts it, and KiCad silently re-nets a \
             via a pad lands on. Choose another position, or pass allow_copper_conflicts: true to \
             apply anyway and fix that copper next; dry_run: true reports the check without \
             moving anything.",
            count = reasons.len(),
            plural = if reasons.len() == 1 { "" } else { "s" },
        );
        let body = json!({
            "message": message,
            "error": ToolErrorKind::PlanBlocked {
                operation: operation.to_string(),
                reasons,
            },
            "copper_check": self.report(),
        });
        CallToolResult {
            content: vec![ToolContent::Text {
                text: body.to_string(),
            }],
            is_error: true,
        }
    }

    /// A dry run's answer: the check, and each footprint's current and
    /// target pose. Nothing was moved.
    pub(crate) fn dry_run_result(&self) -> CallToolResult {
        CallToolResult::json(&self.dry_run_body())
    }

    /// The body of [`Self::dry_run_result`], for a tool that adds to it.
    pub(crate) fn dry_run_body(&self) -> Value {
        let placements = self.placements();
        json!({
            "dry_run": true,
            "count": placements.len(),
            "placements": placements,
            "source": "ipc",
            "copper_check": self.report(),
        })
    }

    /// An applied response with the check added, and a warning, before any
    /// `response` carries, when the caller allowed conflicts that are now on
    /// the board.
    pub(crate) fn applied_result(&self, mut response: Value) -> CallToolResult {
        response["copper_check"] = self.report();
        if self.has_conflicts() {
            let mut warning = format!(
                "Applied with {} copper conflict{} because allow_copper_conflicts was set. KiCad \
                 does not report them: a via under another net's pad is re-netted silently and a \
                 pad on a track shorts it. Remove or reroute that copper next.",
                self.conflicts.len(),
                if self.conflicts.len() == 1 { "" } else { "s" }
            );
            if let Some(more) = response["warning"].as_str() {
                warning = format!("{warning} {more}");
            }
            response["warning"] = json!(warning);
        }
        CallToolResult::json(&response)
    }
}

/// The `copper_check` object of the closed-file path, which cannot run it.
/// It must never read as a pass (GOVERNANCE.md, Evidence).
pub(crate) fn not_run_on_closed_board() -> Value {
    json!({
        "status": "not_run",
        "reason": "no_live_board",
        "detail": NO_LIVE_BOARD_DETAIL,
    })
}

/// What a placement tool's IPC closure hands back.
pub(crate) enum Checked<T> {
    /// The check passed, or found conflicts the caller allowed, and the
    /// placement was applied.
    Applied { applied: T, check: PlacementCheck },
    /// Conflicts the caller did not allow: nothing was moved.
    Blocked(PlacementCheck),
    /// A dry run: nothing was moved.
    DryRun(PlacementCheck),
    /// A footprint to move owns groups, which the move would drop (#701), or
    /// a locked zone, which it would unlock (#1792): `tool`'s `plan_blocked`
    /// refusal naming each one. Nothing was moved, and the copper check did
    /// not run.
    Refused(CallToolResult),
}

/// Refuse `requests` when a footprint they move owns groups or a locked zone,
/// then check them against the live board, then run `apply` only when the
/// check passed, or found conflicts the caller allowed, and this is not a dry
/// run. A check that cannot complete is an error, so nothing is applied on
/// evidence that was never gathered. `tool` names the refusal.
pub(crate) fn check_then_apply<T>(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    tool: &str,
    requests: &[PoseRequest],
    options: CheckOptions,
    apply: impl FnOnce(&KiCadIpcClient) -> anyhow::Result<T>,
) -> anyhow::Result<Checked<T>> {
    check_then_apply_ignoring(
        client,
        document,
        tool,
        requests,
        &HashSet::new(),
        options,
        apply,
    )
}

/// As [`check_then_apply`], leaving out of the test the vias, tracks and arcs
/// whose KIIDs are in `ignored`: those `apply` removes in the same commit.
pub(crate) fn check_then_apply_ignoring<T>(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    tool: &str,
    requests: &[PoseRequest],
    ignored: &HashSet<String>,
    options: CheckOptions,
    apply: impl FnOnce(&KiCadIpcClient) -> anyhow::Result<T>,
) -> anyhow::Result<Checked<T>> {
    let references: Vec<&str> = requests.iter().map(PoseRequest::reference).collect();
    let action = if requests
        .iter()
        .all(|request| matches!(request, PoseRequest::Rotate { .. }))
    {
        "rotate"
    } else {
        "move"
    };
    if let Some(refused) = crate::tools::pcb_footprint_update::refuse_owned_groups(
        client,
        &document,
        tool,
        action,
        Some(&references),
    )? {
        return Ok(Checked::Refused(refused));
    }
    let check = check_live(client, document.clone(), requests, ignored, options.locks)?;
    if options.dry_run {
        // The first footprint of each reference, which is the one that moves.
        let mut wanted: HashSet<&str> = references.iter().copied().collect();
        let mut moved = client.get_items_in(document.clone(), Kot::KotPcbFootprint)?;
        let mut unreadable = Ok(());
        moved.retain(|item| {
            match kiapi::board::types::FootprintInstance::decode(item.value.as_slice()) {
                Ok(held) => wanted.remove(footprint_reference(&held)),
                Err(error) => {
                    unreadable = Err(error);
                    false
                }
            }
        });
        unreadable.context("KiCad returned an invalid footprint item")?;
        client.note_settings_reset_in(&document, &moved);
    }
    apply_unless_blocked(client, check, options, apply)
}

/// Run `apply` when `check` passed, or found conflicts the caller allowed,
/// and this is not a dry run.
pub(crate) fn apply_unless_blocked<T>(
    client: &KiCadIpcClient,
    check: PlacementCheck,
    options: CheckOptions,
    apply: impl FnOnce(&KiCadIpcClient) -> anyhow::Result<T>,
) -> anyhow::Result<Checked<T>> {
    if options.dry_run {
        return Ok(Checked::DryRun(check));
    }
    if check.has_conflicts() && !options.allow_copper_conflicts {
        return Ok(Checked::Blocked(check));
    }
    let applied = apply(client)?;
    Ok(Checked::Applied { applied, check })
}

/// Resolve `requests` against the footprints KiCad holds and test the moved
/// pads against the board's vias, tracks and arcs, less those in `ignored`.
/// Reads only.
pub(crate) fn check_live(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    requests: &[PoseRequest],
    ignored: &HashSet<String>,
    locks: FootprintLocks,
) -> anyhow::Result<PlacementCheck> {
    check_live_with_options(client, document, requests, ignored, None, locks)
}

/// As [`check_live`], with `moved` the vias, tracks and arcs that move with
/// the footprints, at their planned place. The moved pads are tested against
/// the copper that stays, `moved` left out with `ignored`; and the pads of
/// every footprint that stays, where they stand, against `moved`. So no pad
/// ends up on another net's copper, whichever of the two moved. Reads only.
pub(crate) fn check_live_with_copper(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    requests: &[PoseRequest],
    ignored: &HashSet<String>,
    moved: Option<&MovedCopper>,
) -> anyhow::Result<PlacementCheck> {
    check_live_with_options(
        client,
        document,
        requests,
        ignored,
        moved,
        FootprintLocks::Include,
    )
}

fn check_live_with_options(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    requests: &[PoseRequest],
    ignored: &HashSet<String>,
    moved: Option<&MovedCopper>,
    locks: FootprintLocks,
) -> anyhow::Result<PlacementCheck> {
    let incomplete = |error: anyhow::Error| {
        // Copperpour's refusal, over the failure it rests on (#240).
        let refusal = PreflightRefusal::check_incomplete(
            "the copper check could not complete, so nothing was moved",
            &error,
        );
        error.context(refusal)
    };
    let footprints = inventory::<kiapi::board::types::FootprintInstance>(
        client,
        &document,
        Kot::KotPcbFootprint,
        "kiapi.board.types.FootprintInstance",
        |footprint| footprint.id.as_ref(),
    )
    .map_err(|error| {
        // Let the caller keep KiCad's busy/not-ready retry guidance.
        if copperpour_ipc::ApiStatusError::refused_before_any_change(&error).is_some() {
            error
        } else {
            incomplete(error)
        }
    })?;
    let poses = plan_poses(&footprints, requests, locks)?;
    test_copper(client, document, poses, &footprints, ignored, moved).map_err(incomplete)
}

/// The structured kind of a refusal Copperpour made inside `tool`'s
/// placement (#240), naming the argument it is about as `tool` names it:
/// `reference` or `rotation`, and `placements[i].reference` or
/// `placements[i].rotation` in a batch.
pub(crate) fn refusal_kind(
    tool: &str,
    requests: &[PoseRequest],
    refusal: &PreflightRefusal,
) -> ToolErrorKind {
    let argument = |reference: &str, name: &str| {
        let index = requests
            .iter()
            .position(|request| request.reference() == reference);
        match index {
            Some(index) if matches!(requests[index], PoseRequest::Set(_)) => {
                format!("placements[{index}].{name}")
            }
            _ => name.to_string(),
        }
    };
    crate::tools::pcb_board::preflight_refusal_kind(tool, refusal, argument)
}

/// Test the planned pads against the board's vias, tracks and arcs, less
/// those in `ignored` and in `moved`; and the pads of the footprints that
/// stay against `moved`.
fn test_copper(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    poses: Vec<PlannedPose>,
    footprints: &[kiapi::board::types::FootprintInstance],
    ignored: &HashSet<String>,
    moved: Option<&MovedCopper>,
) -> anyhow::Result<PlacementCheck> {
    let mut check = PlacementCheck {
        poses,
        conflicts: Vec::new(),
        pad_count: 0,
        layers: Vec::new(),
        via_count: 0,
        track_count: 0,
        arc_count: 0,
        moved: moved.map(|moved| MovedCoverage {
            via_count: moved.vias.len(),
            track_count: moved.tracks.len(),
            arc_count: moved.arcs.len(),
            staying_pad_count: 0,
        }),
    };
    let empty = MovedCopper::default();
    let moved = moved.unwrap_or(&empty);
    if check.poses.iter().all(|pose| pose.pads.is_empty()) && moved.is_empty() {
        return Ok(check);
    }

    let copper = enabled_copper(client, &document)?;

    let mut vias = inventory::<kiapi::board::types::Via>(
        client,
        &document,
        Kot::KotPcbVia,
        "kiapi.board.types.Via",
        |via| via.id.as_ref(),
    )?;
    let mut tracks = inventory::<kiapi::board::types::Track>(
        client,
        &document,
        Kot::KotPcbTrace,
        "kiapi.board.types.Track",
        |track| track.id.as_ref(),
    )?;
    let mut arcs = inventory::<kiapi::board::types::Arc>(
        client,
        &document,
        Kot::KotPcbArc,
        "kiapi.board.types.Arc",
        |arc| arc.id.as_ref(),
    )?;
    let moving: HashSet<String> = moved.ids().collect();
    let stays = |id: &Option<kiapi::common::types::Kiid>| {
        let id = kiid(id);
        !ignored.contains(&id) && !moving.contains(&id)
    };
    vias.retain(|via| stays(&via.id));
    tracks.retain(|track| stays(&track.id));
    arcs.retain(|arc| stays(&arc.id));
    check.via_count = vias.len();
    check.track_count = tracks.len();
    check.arc_count = arcs.len();
    let staying = staying_poses(client, &document, footprints, &check.poses, moved, &copper)?;

    let via_ids: Vec<String> = vias.iter().map(|via| kiid(&via.id)).collect();
    let moved_via_ids: Vec<String> = moved.vias.iter().map(|via| kiid(&via.id)).collect();
    let pads: Vec<&PadCopper> = check
        .poses
        .iter()
        .chain(&staying)
        .flat_map(|pose| &pose.pads)
        .collect();
    let presence = Presence::read(
        client,
        &document,
        &pads,
        via_ids.iter().chain(&moved_via_ids),
        &copper,
    )?;
    let present = |id: &str, layer: BoardLayer| presence.on(id, layer);
    let present_pad = |pad: &PadCopper, layer: BoardLayer| presence.pad_on(pad, layer);
    // The copper on `layer` of the given vias, tracks and arcs.
    let obstacles_on = |layer: BoardLayer,
                        vias: &[kiapi::board::types::Via],
                        via_ids: &[String],
                        tracks: &[kiapi::board::types::Track],
                        arcs: &[kiapi::board::types::Arc]|
     -> anyhow::Result<Vec<Obstacle>> {
        let mut obstacles = Vec::new();
        for (via, id) in vias.iter().zip(via_ids) {
            if present(id, layer) {
                obstacles.push(via_obstacle(via, layer)?);
            }
        }
        for track in tracks.iter().filter(|track| track.layer == layer as i32) {
            obstacles.push(track_obstacle(track)?);
        }
        for arc in arcs.iter().filter(|arc| arc.layer == layer as i32) {
            obstacles.push(arc_obstacle(arc)?);
        }
        Ok(obstacles)
    };

    // Where a flip puts the copper a pad has on each layer: F.Cu and B.Cu
    // swap, and `In<k>.Cu` goes to `In<N-1-k>.Cu`.
    let mut flipped = std::collections::HashMap::new();
    if check
        .poses
        .iter()
        .any(|pose| pose.mirror_about_y_nm.is_some())
    {
        let stack = CopperStack::new(copper.len() as u32)?;
        for &layer in &copper {
            let to = flip_layer(&layer_label(layer), stack)?;
            flipped.insert(layer as i32, copperpour_ipc::builders::layer_from_name(&to));
        }
    }

    let mut found = Vec::new();
    let mut tested_pads = [HashSet::new(), HashSet::new()];
    let mut tested_layers = HashSet::new();
    // The copper of the given layer that each side is tested against.
    let mut obstacles_by_layer = std::collections::HashMap::new();
    // Side 0: the moved pads, tested against the copper that stays; side 1:
    // the pads that stay, tested against the copper that moves.
    let sides = [&check.poses, &staying];
    for (layer_index, &layer) in copper.iter().enumerate() {
        let mut on_layer = Vec::new();
        for (side, poses) in sides.iter().enumerate() {
            for (pose_index, pose) in poses.iter().enumerate() {
                for (pad_index, pad) in pose.pads.iter().enumerate() {
                    if present_pad(pad, layer) {
                        on_layer.push((side, pose_index, pad_index));
                    }
                }
            }
        }
        if on_layer.is_empty() {
            continue;
        }
        let layer_name = layer_label(layer);
        let pad_ids: Vec<String> = on_layer
            .iter()
            .map(|&(side, pose, pad)| sides[side][pose].pads[pad].kiid.clone())
            .collect();
        let outlines = client.get_pad_shapes_as_polygons_in(document.clone(), &pad_ids, layer)?;

        for (&(side, pose_index, pad_index), mut outline) in on_layer.iter().zip(outlines) {
            let pose = &sides[side][pose_index];
            let pad = &pose.pads[pad_index];
            let tested = match pose.mirror_about_y_nm {
                Some(_) => flipped[&(layer as i32)],
                None => layer,
            };
            use std::collections::hash_map::Entry;
            let obstacles = match obstacles_by_layer.entry(tested as i32) {
                Entry::Occupied(held) => held.into_mut(),
                Entry::Vacant(slot) => slot.insert([
                    obstacles_on(tested, &vias, &via_ids, &tracks, &arcs)?,
                    obstacles_on(
                        tested,
                        &moved.vias,
                        &moved_via_ids,
                        &moved.tracks,
                        &moved.arcs,
                    )?,
                ]),
            };
            let obstacles = &obstacles[side];
            // After a flip KiCad can return the old outline on the new layer
            // (`issue_261_flip.README.md`). Check it before any transform.
            // Off-centre copper need not cover the pad's position.
            let covered = !pad.centred || {
                let held = Region::from_polygon(&outline).with_context(|| {
                    format!(
                        "KiCad's outline of {} pad {} on {layer_name}",
                        pose.reference, pad.number
                    )
                })?;
                ring_contains(&held.rings[0], pad.position)
            };
            if pose.mirror_about_y_nm.is_some() {
                if presence.stale.contains(&pad.kiid) || !covered {
                    anyhow::bail!(
                        "KiCad still answers {} pad {} on {layer_name} as before an earlier \
                         flip, so where this flip puts it cannot be read; save the board and \
                         reopen it in KiCad, then flip again",
                        pose.reference,
                        pad.number
                    );
                }
            } else if !covered {
                return Err(stale_outline(&pose.reference, pad, &layer_name));
            }
            for xform in &pose.xforms {
                transform_polygon(&mut outline, xform);
            }
            if let Some(axis_nm) = pose.mirror_about_y_nm {
                mirror_polygon(&mut outline, axis_nm);
            }
            let region = Region::from_polygon(&outline).with_context(|| {
                format!(
                    "KiCad's outline of {} pad {} on {layer_name}",
                    pose.reference, pad.number
                )
            })?;
            tested_layers.insert(tested as i32);
            tested_pads[side].insert(pad.kiid.clone());
            for (obstacle_index, obstacle) in obstacles.iter().enumerate() {
                if same_net(&pad.net, &obstacle.net) || !region.touches_any(&obstacle.capsules) {
                    continue;
                }
                found.push((
                    (side, pose_index, pad_index, layer_index, obstacle_index),
                    CopperConflict {
                        reference: pose.reference.clone(),
                        pad: pad.number.clone(),
                        pad_net: pad.net.clone(),
                        layer: layer_label(tested),
                        item_kind: obstacle.kind,
                        item_uuid: obstacle.uuid.clone(),
                        item_net: obstacle.net.clone(),
                    },
                ));
            }
        }
    }
    check.layers = copper
        .iter()
        .filter(|layer| tested_layers.contains(&(**layer as i32)))
        .map(|layer| layer_label(*layer))
        .collect();
    found.sort_by_key(|(order, _)| *order);
    check.conflicts = found.into_iter().map(|(_, conflict)| conflict).collect();
    check.pad_count = tested_pads[0].len();
    if let Some(coverage) = check.moved.as_mut() {
        coverage.staying_pad_count = tested_pads[1].len();
    }
    Ok(check)
}

/// The footprints that stay, where they stand, whose pads could touch
/// `moved` ([`footprints_meeting`]); the moved copper's box is taken from the
/// capsules the test itself uses, at their widest layer.
fn staying_poses(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    footprints: &[kiapi::board::types::FootprintInstance],
    poses: &[PlannedPose],
    moved: &MovedCopper,
    copper: &[BoardLayer],
) -> anyhow::Result<Vec<PlannedPose>> {
    if moved.is_empty() {
        return Ok(Vec::new());
    }
    let mut reach = Vec::new();
    for via in &moved.vias {
        for &layer in copper {
            reach.push(via_obstacle(via, layer)?);
        }
    }
    for track in &moved.tracks {
        reach.push(track_obstacle(track)?);
    }
    for arc in &moved.arcs {
        reach.push(arc_obstacle(arc)?);
    }
    let capsules: Vec<Capsule> = reach
        .iter()
        .flat_map(|obstacle| obstacle.capsules.iter().copied())
        .collect();
    let moving: HashSet<&str> = poses.iter().map(|pose| pose.reference.as_str()).collect();
    let staying: Vec<_> = footprints
        .iter()
        .filter(|footprint| !moving.contains(footprint_reference(footprint)))
        .collect();
    let mut near = Vec::new();
    for footprint in footprints_meeting(client, document, staying, &capsules)? {
        let reference = footprint_reference(footprint).to_string();
        let held = Pose::held_by(footprint);
        near.push(PlannedPose {
            pads: pads_of(footprint, &reference)?,
            reference,
            current: held,
            target: held,
            xforms: Vec::new(),
            mirror_about_y_nm: None,
        });
    }
    Ok(near)
}

/// Of `footprints`, those whose pads could touch one of `capsules`: KiCad's
/// box of the footprint (`GetBoundingBox`, without its text) must meet the
/// capsule's box grown by the touch tolerance. That narrowing never drops a
/// pad that could touch: a footprint's box holds every pad's box
/// (`pcbnew/footprint.cpp:1802-1803` at 10.0.6), a pad's box its shape on
/// every layer (`pcbnew/pad.cpp:1108-1140`), and the outline the test reads
/// is drawn inside that shape (`ERROR_INSIDE`,
/// `pcbnew/api/api_handler_pcb.cpp:1302-1303`).
fn footprints_meeting<'a>(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    footprints: Vec<&'a kiapi::board::types::FootprintInstance>,
    capsules: &[Capsule],
) -> anyhow::Result<Vec<&'a kiapi::board::types::FootprintInstance>> {
    let reach: Vec<(Point, Point)> = capsules
        .iter()
        .map(|capsule| {
            let grow = capsule.radius_nm + TOUCH_TOLERANCE_NM;
            (
                (
                    capsule.a.0.min(capsule.b.0) - grow,
                    capsule.a.1.min(capsule.b.1) - grow,
                ),
                (
                    capsule.a.0.max(capsule.b.0) + grow,
                    capsule.a.1.max(capsule.b.1) + grow,
                ),
            )
        })
        .collect();
    let ids: Vec<String> = footprints
        .iter()
        .map(|footprint| kiid(&footprint.id))
        .collect();
    let boxes = client.get_item_boxes_in(document.clone(), &ids)?;
    let mut near = Vec::new();
    for (footprint, id) in footprints.into_iter().zip(&ids) {
        let bounds = boxes
            .get(id)
            .with_context(|| format!("KiCad gave no box for footprint {id}"))?;
        let (at, size) = (
            point(bounds.position.unwrap_or_default()),
            point(bounds.size.unwrap_or_default()),
        );
        let meets = |(low, high): &(Point, Point)| {
            low.0 <= at.0 + size.0 && at.0 <= high.0 && low.1 <= at.1 + size.1 && at.1 <= high.1
        };
        if reach.iter().any(meets) {
            near.push(footprint);
        }
    }
    Ok(near)
}

/// A track, arc or via `apply_copper` plans: the request's name for it
/// (`tracks[1]`), its net, the copper layers it spans and its copper there. A
/// via's pad is its planned size on every layer of its drill span.
pub(crate) struct PlannedCopper {
    item: String,
    kind: &'static str,
    net: String,
    /// The first and last copper layer it has copper on, in KiCad's order
    /// (`BL_F_Cu`, `BL_In1_Cu` … `BL_In30_Cu`, `BL_B_Cu` ascend).
    span: (BoardLayer, BoardLayer),
    capsules: Vec<Capsule>,
}

impl PlannedCopper {
    pub(crate) fn track(
        item: String,
        start: (i64, i64),
        end: (i64, i64),
        width_nm: i64,
        layer: BoardLayer,
        net: &str,
    ) -> Self {
        Self {
            item,
            kind: "track",
            net: net.to_string(),
            span: (layer, layer),
            capsules: vec![Capsule {
                a: (start.0 as f64, start.1 as f64),
                b: (end.0 as f64, end.1 as f64),
                radius_nm: width_nm as f64 / 2.0,
            }],
        }
    }

    /// An arc track through `points`: its start, middle and end.
    pub(crate) fn arc(
        item: String,
        points: [(i64, i64); 3],
        width_nm: i64,
        layer: BoardLayer,
        net: &str,
    ) -> Self {
        Self {
            item,
            kind: "arc",
            net: net.to_string(),
            span: (layer, layer),
            capsules: arc_capsules(points.map(|(x, y)| (x as f64, y as f64)), width_nm),
        }
    }

    /// A via; `span` is its drill's ends, the one nearer F.Cu first.
    pub(crate) fn via(
        item: String,
        position: (i64, i64),
        size_nm: i64,
        span: (BoardLayer, BoardLayer),
        net: &str,
    ) -> Self {
        let center = (position.0 as f64, position.1 as f64);
        Self {
            item,
            kind: "via",
            net: net.to_string(),
            span,
            capsules: vec![Capsule {
                a: center,
                b: center,
                radius_nm: size_nm as f64 / 2.0,
            }],
        }
    }

    /// A track, arc or via in KiCad's own message. A via is one item for each
    /// run of layers its copper has the same size on.
    pub(crate) fn from_message(
        item: String,
        message: &prost_types::Any,
    ) -> anyhow::Result<Vec<Self>> {
        use kiapi::board::types::{Arc, Track, Via};
        let bytes = message.value.as_slice();
        let layer = |layer: i32| {
            BoardLayer::try_from(layer).with_context(|| format!("{item} is on no known layer"))
        };
        let on_layers = if any_is(message, "kiapi.board.types.Track") {
            let track = Track::decode(bytes)?;
            vec![(layer(track.layer)?, track_obstacle(&track)?)]
        } else if any_is(message, "kiapi.board.types.Arc") {
            let arc = Arc::decode(bytes)?;
            vec![(layer(arc.layer)?, arc_obstacle(&arc)?)]
        } else {
            let via = Via::decode(bytes)?;
            let drill = via
                .pad_stack
                .as_ref()
                .and_then(|stack| stack.drill.as_ref());
            let drill = drill.with_context(|| format!("{item} has no drill"))?;
            (drill.start_layer..=drill.end_layer)
                .map(|on| layer(on).and_then(|on| Ok((on, via_obstacle(&via, on)?))))
                .collect::<anyhow::Result<_>>()?
        };
        let radius = |copper: &Obstacle| copper.capsules[0].radius_nm;
        Ok(on_layers
            .chunk_by(|(_, one), (_, next)| radius(one) == radius(next))
            .map(|run| Self {
                item: item.clone(),
                kind: run[0].1.kind,
                net: run[0].1.net.clone(),
                span: (run[0].0, run[run.len() - 1].0),
                capsules: run[0].1.capsules.clone(),
            })
            .collect())
    }

    fn on(&self, layer: BoardLayer) -> bool {
        (self.span.0 as i32..=self.span.1 as i32).contains(&(layer as i32))
    }

    fn conflict(&self, layer: &str, with: Touched) -> PlannedConflict {
        PlannedConflict {
            planned: self.item.clone(),
            planned_kind: self.kind,
            planned_net: self.net.clone(),
            layer: layer.to_string(),
            item_kind: with.kind,
            item_uuid: with.uuid,
            item_net: with.net,
            item_reference: with.reference,
            item_pad: with.pad,
        }
    }
}

/// The board copper a planned item touches.
struct Touched {
    kind: &'static str,
    uuid: String,
    net: String,
    reference: Option<String>,
    pad: Option<String>,
}

/// A planned track, arc or via that would touch copper of another net. `item_*`
/// is the board's copper, as in [`CopperConflict`]; for a pad, its footprint's
/// reference and its number too.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct PlannedConflict {
    planned: String,
    planned_kind: &'static str,
    planned_net: String,
    layer: String,
    item_kind: &'static str,
    item_uuid: String,
    item_net: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    item_reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    item_pad: Option<String>,
}

impl PlannedConflict {
    fn describe(&self) -> String {
        let item = match (&self.item_reference, &self.item_pad) {
            (Some(reference), Some(pad)) => format!("{reference} pad {pad}"),
            _ => format!("{} {}", self.item_kind, self.item_uuid),
        };
        format!(
            "{} ({} on {}) touches {item} ({}) on {}",
            self.planned,
            self.planned_kind,
            net_label(&self.planned_net),
            net_label(&self.item_net),
            self.layer
        )
    }
}

/// What the check found for a planned batch, and what it read to find it.
pub(crate) struct PlannedCheck {
    conflicts: Vec<PlannedConflict>,
    pad_count: usize,
    layers: Vec<String>,
    via_count: usize,
    track_count: usize,
    arc_count: usize,
}

impl PlannedCheck {
    pub(crate) fn conflict_count(&self) -> usize {
        self.conflicts.len()
    }

    pub(crate) fn has_conflicts(&self) -> bool {
        !self.conflicts.is_empty()
    }

    /// The `copper_check` object of a response, in the placement tools' form.
    pub(crate) fn report(&self) -> Value {
        json!({
            "status": if self.has_conflicts() { "conflicts" } else { "clear" },
            "conflict_count": self.conflicts.len(),
            "conflicts": self.conflicts,
            "coverage": {
                "pad_count": self.pad_count,
                "layers": self.layers,
                "via_count": self.via_count,
                "track_count": self.track_count,
                "arc_count": self.arc_count,
            },
        })
    }

    /// The check without its contacts with vias, tracks and arcs that have no
    /// net: on commit KiCad gives those the net of the copper they join, but
    /// never a pad, which stays shorted (#2197) unless the new copper has no
    /// net either.
    pub(crate) fn between_nets(mut self) -> Self {
        self.conflicts.retain(|conflict| {
            !conflict.item_net.is_empty()
                || (conflict.item_pad.is_some() && !conflict.planned_net.is_empty())
        });
        self
    }

    /// Whether the planned copper touches copper with no net.
    pub(crate) fn touches_no_net(&self) -> bool {
        self.conflicts
            .iter()
            .any(|conflict| conflict.item_net.is_empty())
    }

    /// The conflicts of the planned items whose names `keep` accepts, with the
    /// same coverage: what one of several candidates tested in one check found.
    pub(crate) fn of_items(&self, keep: impl Fn(&str) -> bool) -> PlannedCheck {
        PlannedCheck {
            conflicts: self
                .conflicts
                .iter()
                .filter(|conflict| keep(&conflict.planned))
                .cloned()
                .collect(),
            pad_count: self.pad_count,
            layers: self.layers.clone(),
            via_count: self.via_count,
            track_count: self.track_count,
            arc_count: self.arc_count,
        }
    }

    /// Each conflict in words, as a refusal's reasons name it.
    pub(crate) fn conflict_reasons(&self) -> Vec<String> {
        self.conflicts
            .iter()
            .map(PlannedConflict::describe)
            .collect()
    }
}

/// Each pair of `planned` items on different nets whose copper touches on a
/// layer both have, in words. Neither [`check_planned`] nor a DRC is sure to
/// find these: KiCad moves one that reaches no pad onto the other's net as it
/// loads the copy, and then there is nothing to report.
pub(crate) fn planned_contacts(planned: &[PlannedCopper]) -> Vec<String> {
    let mut contacts = Vec::new();
    for (index, item) in planned.iter().enumerate() {
        for other in &planned[index + 1..] {
            let layer = (item.span.0 as i32).max(other.span.0 as i32);
            if layer > (item.span.1 as i32).min(other.span.1 as i32)
                || same_net(&item.net, &other.net)
                || !item
                    .capsules
                    .iter()
                    .any(|own| other.capsules.iter().any(|capsule| own.touches(capsule)))
            {
                continue;
            }
            let layer = BoardLayer::try_from(layer).map_or_else(|_| layer.to_string(), layer_label);
            contacts.push(format!(
                "{} ({} on {}) touches {} ({} on {}) on {layer}",
                item.item, item.kind, item.net, other.item, other.kind, other.net
            ));
        }
    }
    contacts
}

/// Test `planned` against the board KiCad holds: each item against the pads
/// of other nets on its layers, with KiCad's own outlines, and against the
/// vias, tracks and arcs of other nets, less those in `ignored`, which can name
/// a footprint too, for its pads. Reads only. A
/// check that cannot complete is Copperpour's `check_incomplete` refusal, but
/// KiCad turning a read away as busy keeps its retry guidance.
pub(crate) fn check_planned(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    planned: &[PlannedCopper],
    ignored: &HashSet<String>,
) -> anyhow::Result<PlannedCheck> {
    test_planned(client, document, planned, ignored).map_err(|error| {
        if copperpour_ipc::ApiStatusError::refused_before_any_change(&error).is_some() {
            return error;
        }
        let refusal =
            PreflightRefusal::check_incomplete("the copper check could not complete", &error);
        error.context(refusal)
    })
}

fn test_planned(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    planned: &[PlannedCopper],
    ignored: &HashSet<String>,
) -> anyhow::Result<PlannedCheck> {
    let copper = enabled_copper(client, &document)?;
    let mut footprints = inventory::<kiapi::board::types::FootprintInstance>(
        client,
        &document,
        Kot::KotPcbFootprint,
        "kiapi.board.types.FootprintInstance",
        |footprint| footprint.id.as_ref(),
    )?;
    footprints.retain(|footprint| !ignored.contains(&kiid(&footprint.id)));
    let mut vias = inventory::<kiapi::board::types::Via>(
        client,
        &document,
        Kot::KotPcbVia,
        "kiapi.board.types.Via",
        |via| via.id.as_ref(),
    )?;
    let mut tracks = inventory::<kiapi::board::types::Track>(
        client,
        &document,
        Kot::KotPcbTrace,
        "kiapi.board.types.Track",
        |track| track.id.as_ref(),
    )?;
    let mut arcs = inventory::<kiapi::board::types::Arc>(
        client,
        &document,
        Kot::KotPcbArc,
        "kiapi.board.types.Arc",
        |arc| arc.id.as_ref(),
    )?;
    vias.retain(|via| !ignored.contains(&kiid(&via.id)));
    tracks.retain(|track| !ignored.contains(&kiid(&track.id)));
    arcs.retain(|arc| !ignored.contains(&kiid(&arc.id)));

    let capsules: Vec<Capsule> = planned
        .iter()
        .flat_map(|item| item.capsules.iter().copied())
        .collect();
    let mut pads = Vec::new();
    for footprint in footprints_meeting(client, &document, footprints.iter().collect(), &capsules)?
    {
        let reference = footprint_reference(footprint);
        for pad in pads_of(footprint, reference)? {
            pads.push((reference.to_string(), pad));
        }
    }
    let via_ids: Vec<String> = vias.iter().map(|via| kiid(&via.id)).collect();
    let pad_refs: Vec<&PadCopper> = pads.iter().map(|(_, pad)| pad).collect();
    let presence = Presence::read(client, &document, &pad_refs, &via_ids, &copper)?;

    // Each conflict with the planned item and layer it is found for, so the
    // report follows the plan's order.
    let mut found = Vec::new();
    let mut tested_pads = HashSet::new();
    let mut layers = Vec::new();
    for (layer_index, &layer) in copper.iter().enumerate() {
        let on_layer: Vec<(usize, &PlannedCopper)> = planned
            .iter()
            .enumerate()
            .filter(|(_, item)| item.on(layer))
            .collect();
        if on_layer.is_empty() {
            continue;
        }
        let layer_name = layer_label(layer);
        layers.push(layer_name.clone());

        let present: Vec<&(String, PadCopper)> = pads
            .iter()
            .filter(|(_, pad)| presence.pad_on(pad, layer))
            .collect();
        let ids: Vec<String> = present.iter().map(|(_, pad)| pad.kiid.clone()).collect();
        let outlines = client.get_pad_shapes_as_polygons_in(document.clone(), &ids, layer)?;
        for ((reference, pad), outline) in present.into_iter().zip(outlines) {
            let region = Region::from_polygon(&outline).with_context(|| {
                format!(
                    "KiCad's outline of {reference} pad {} on {layer_name}",
                    pad.number
                )
            })?;
            if pad.centred && !ring_contains(&region.rings[0], pad.position) {
                return Err(stale_outline(reference, pad, &layer_name));
            }
            tested_pads.insert(pad.kiid.clone());
            for &(index, item) in &on_layer {
                if same_net(&pad.net, &item.net) || !region.touches_any(&item.capsules) {
                    continue;
                }
                let with = Touched {
                    kind: "pad",
                    uuid: pad.kiid.clone(),
                    net: pad.net.clone(),
                    reference: Some(reference.clone()),
                    pad: Some(pad.number.clone()),
                };
                found.push(((index, layer_index), item.conflict(&layer_name, with)));
            }
        }

        let mut obstacles = Vec::new();
        for (via, id) in vias.iter().zip(&via_ids) {
            if presence.on(id, layer) {
                obstacles.push(via_obstacle(via, layer)?);
            }
        }
        for track in tracks.iter().filter(|track| track.layer == layer as i32) {
            obstacles.push(track_obstacle(track)?);
        }
        for arc in arcs.iter().filter(|arc| arc.layer == layer as i32) {
            obstacles.push(arc_obstacle(arc)?);
        }
        for &(index, item) in &on_layer {
            for obstacle in &obstacles {
                if same_net(&obstacle.net, &item.net) || !obstacle.touches_any(&item.capsules) {
                    continue;
                }
                let with = Touched {
                    kind: obstacle.kind,
                    uuid: obstacle.uuid.clone(),
                    net: obstacle.net.clone(),
                    reference: None,
                    pad: None,
                };
                found.push(((index, layer_index), item.conflict(&layer_name, with)));
            }
        }
    }
    // Stable, so pads come before other copper for one item on one layer.
    found.sort_by_key(|(order, _)| *order);
    Ok(PlannedCheck {
        conflicts: found.into_iter().map(|(_, conflict)| conflict).collect(),
        pad_count: tested_pads.len(),
        layers,
        via_count: vias.len(),
        track_count: tracks.len(),
        arc_count: arcs.len(),
    })
}

/// Resolve each request against the footprint it names, as the placement
/// that follows will: a batch refuses a reference the board holds twice,
/// while a single move or rotation and an alignment take the first, as
/// `move_footprint`, `rotate_footprint` and `get_footprint` do, and a flip
/// takes the footprint with its KIID.
fn plan_poses(
    footprints: &[kiapi::board::types::FootprintInstance],
    requests: &[PoseRequest],
    locks: FootprintLocks,
) -> anyhow::Result<Vec<PlannedPose>> {
    let mut resolved = Vec::with_capacity(requests.len());
    let mut missing = Vec::new();
    for request in requests {
        let reference = request.reference();
        let mut matches = footprints.iter().filter(|footprint| match request {
            PoseRequest::Flip { kiid: wanted, .. } => kiid(&footprint.id) == *wanted,
            _ => footprint_reference(footprint) == reference,
        });
        let Some(footprint) = matches.next() else {
            missing.push(reference);
            continue;
        };
        if matches!(request, PoseRequest::Set(_)) && matches.next().is_some() {
            return Err(PreflightRefusal::new(
                PreflightCause::DuplicateReference {
                    reference: reference.to_string(),
                },
                format!("footprint reference '{reference}' appears more than once on the board"),
            )
            .into());
        }
        resolved.push((request, footprint));
    }
    if !missing.is_empty() {
        let reason = match missing.as_slice() {
            [one] => format!("footprint {one} not found on board"),
            many => format!("footprints {} not found on board", many.join(", ")),
        };
        return Err(PreflightRefusal::new(
            PreflightCause::MissingReferences {
                references: missing
                    .iter()
                    .map(|reference| reference.to_string())
                    .collect(),
            },
            reason,
        )
        .into());
    }
    locks.check(resolved.iter().map(|&(request, footprint)| {
        let label = match request {
            PoseRequest::Flip {
                kiid, reference, ..
            } if reference.is_empty() => kiid.as_str(),
            _ => request.reference(),
        };
        (
            label,
            copperpour_ipc::builders::footprint_is_locked(footprint),
        )
    }))?;

    let mut poses = Vec::with_capacity(resolved.len());
    for (request, footprint) in resolved {
        let reference = request.reference();
        let current = Pose::held_by(footprint);
        let target = match request {
            PoseRequest::Move { x_mm, y_mm, .. } => Pose {
                position: vec2(*x_mm, *y_mm),
                ..current
            },
            PoseRequest::Rotate { rotation_deg, .. } => Pose {
                rotation_deg: *rotation_deg,
                ..current
            },
            PoseRequest::Set(placement) => Pose {
                position: vec2(placement.x, placement.y),
                rotation_deg: placement.rotation,
                layer: None,
            },
            PoseRequest::Align { y, value_mm, .. } => {
                let mut position = current.position;
                if *y {
                    position.y_nm = mm_to_nm(*value_mm);
                } else {
                    position.x_nm = mm_to_nm(*value_mm);
                }
                Pose {
                    position,
                    ..current
                }
            }
            PoseRequest::Flip { layer, .. } => {
                poses.push(plan_flip(footprint, reference, *layer)?);
                continue;
            }
        };
        poses.push(PlannedPose {
            reference: reference.to_string(),
            current,
            target,
            xforms: placement_xforms(footprint, target.position, target.rotation_deg),
            mirror_about_y_nm: None,
            pads: pads_of(footprint, reference)?,
        });
    }
    Ok(poses)
}

/// A flip of `footprint` to `layer`: KiCad's `FlipItems` (`BFD_TOP_BOTTOM`)
/// mirrors it top to bottom about its anchor and negates its angle. A
/// footprint already on `layer` does not move, so it has no pads to test.
fn plan_flip(
    footprint: &kiapi::board::types::FootprintInstance,
    reference: &str,
    layer: BoardLayer,
) -> anyhow::Result<PlannedPose> {
    let current = Pose {
        layer: BoardLayer::try_from(footprint.layer).ok(),
        ..Pose::held_by(footprint)
    };
    if footprint.layer == layer as i32 {
        return Ok(PlannedPose {
            reference: reference.to_string(),
            current,
            target: current,
            xforms: Vec::new(),
            mirror_about_y_nm: None,
            pads: Vec::new(),
        });
    }
    Ok(PlannedPose {
        reference: reference.to_string(),
        current,
        target: Pose {
            // Negated as KiCad holds it, 0° staying 0° rather than -0°.
            rotation_deg: 0.0 - current.rotation_deg,
            layer: Some(layer),
            ..current
        },
        xforms: Vec::new(),
        mirror_about_y_nm: Some(current.position.y_nm),
        pads: pads_of(footprint, reference)?,
    })
}

/// Mirror `polygon` top to bottom about y = `axis_nm`, as KiCad mirrors a
/// footprint's pads when it flips it.
fn mirror_polygon(polygon: &mut kiapi::common::types::PolygonWithHoles, axis_nm: i64) {
    use kiapi::common::types::poly_line_node::Geometry;
    let mirror = |vector: &mut Vector2| vector.y_nm = 2 * axis_nm - vector.y_nm;
    for ring in polygon.outline.iter_mut().chain(polygon.holes.iter_mut()) {
        for node in &mut ring.nodes {
            match &mut node.geometry {
                Some(Geometry::Point(vertex)) => mirror(vertex),
                Some(Geometry::Arc(arc)) => {
                    for end in [&mut arc.start, &mut arc.mid, &mut arc.end]
                        .into_iter()
                        .flatten()
                    {
                        mirror(end);
                    }
                }
                None => {}
            }
        }
    }
}

pub(super) fn footprint_reference(footprint: &kiapi::board::types::FootprintInstance) -> &str {
    footprint
        .reference_field
        .as_ref()
        .and_then(|field| field.text.as_ref())
        .and_then(|text| text.text.as_ref())
        .map(|text| text.text.as_str())
        .unwrap_or("")
}

fn pads_of(
    footprint: &kiapi::board::types::FootprintInstance,
    reference: &str,
) -> anyhow::Result<Vec<PadCopper>> {
    let Some(definition) = footprint.definition.as_ref() else {
        return Ok(Vec::new());
    };
    let mut pads = Vec::new();
    for item in &definition.items {
        if !any_is(item, "kiapi.board.types.Pad") {
            continue;
        }
        let pad = kiapi::board::types::Pad::decode(item.value.as_slice())
            .with_context(|| format!("footprint '{reference}' has an unreadable pad"))?;
        let pad_kiid = kiid(&pad.id);
        anyhow::ensure!(
            !pad_kiid.is_empty(),
            "footprint '{reference}' pad '{}' has no KIID to ask KiCad its shape by",
            pad.number
        );
        let copper_layers = pad
            .pad_stack
            .as_ref()
            .map(|stack| {
                stack
                    .layers
                    .iter()
                    .filter_map(|layer| BoardLayer::try_from(*layer).ok())
                    .filter(|layer| is_copper_layer(*layer))
                    .collect()
            })
            .unwrap_or_default();
        let centred = pad.pad_stack.as_ref().is_none_or(|stack| {
            stack.copper_layers.iter().all(|layer| {
                layer
                    .offset
                    .is_none_or(|offset| offset == Vector2::default())
            })
        });
        pads.push(PadCopper {
            kiid: pad_kiid,
            number: pad.number,
            net: pad.net.map(|net| net.name).unwrap_or_default(),
            copper_layers,
            position: point(pad.position.unwrap_or_default()),
            centred,
        });
    }
    Ok(pads)
}

fn inventory<M: Message + Default>(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    kind: Kot,
    type_name: &str,
    id: impl Fn(&M) -> Option<&Kiid>,
) -> anyhow::Result<Vec<M>> {
    Ok(client
        .read_item_inventory_in_order(document, kind, type_name, id)
        .with_context(|| format!("cannot read {type_name} inventory"))?
        .into_iter()
        .map(|(_, item)| item)
        .collect())
}

/// The board's enabled copper layers, as KiCad orders them.
fn enabled_copper(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
) -> anyhow::Result<Vec<BoardLayer>> {
    let copper: Vec<BoardLayer> = client
        .get_enabled_layers_in(document.clone())?
        .layers
        .iter()
        .filter_map(|layer| BoardLayer::try_from(layer.id).ok())
        .filter(|layer| is_copper_layer(*layer))
        .collect();
    anyhow::ensure!(
        !copper.is_empty(),
        "KiCad reported no enabled copper layer on this board"
    );
    Ok(copper)
}

/// Which copper layers hold each pad's and via's copper.
///
/// `GetPadShapeAsPolygon` answers for layers a pad has no copper on, so
/// presence decides which layers hold copper. A pair KiCad leaves out or
/// calls unknown does not exclude a layer the pad lists: a needless test,
/// never a missed one.
///
/// Presence is stale right after KiCad's native `FlipItems`: in the live
/// capture behind #1287 (`issue_1287_footprints.ipc.bin`) the footprint,
/// its layer, and each pad's padstack layers are on B.Cu while presence
/// still answers F.Cu present and B.Cu not present, and it keeps doing so
/// until the board is saved and reloaded. A pad KiCad calls present on a
/// layer its own padstack does not list therefore has an unusable
/// presence answer, and its listed layers decide alone. Where presence
/// does not contradict the padstack, both must agree, so a shape KiCad
/// removes on an unconnected layer stays excluded.
struct Presence {
    answers: std::collections::HashMap<(String, i32), kiapi::board::commands::PadstackPresence>,
    /// The pads whose presence answer is stale.
    stale: HashSet<String>,
}

impl Presence {
    /// KiCad's answer for `pads` and the vias with KIIDs `vias`, on `copper`.
    fn read<'a>(
        client: &KiCadIpcClient,
        document: &DocumentSpecifier,
        pads: &[&PadCopper],
        vias: impl IntoIterator<Item = &'a String>,
        copper: &[BoardLayer],
    ) -> anyhow::Result<Self> {
        let mut ids: Vec<String> = pads.iter().map(|pad| pad.kiid.clone()).collect();
        ids.extend(vias.into_iter().cloned());
        let answers = client.check_padstack_presence_in(document.clone(), &ids, copper)?;
        let stale = pads
            .iter()
            .filter(|pad| {
                // A pad with no listed layers has only presence to go by.
                !pad.copper_layers.is_empty()
                    && copper.iter().any(|&layer| {
                        answers.get(&(pad.kiid.clone(), layer as i32))
                            == Some(&kiapi::board::commands::PadstackPresence::PspPresent)
                            && !pad.copper_layers.contains(&layer)
                    })
            })
            .map(|pad| pad.kiid.clone())
            .collect();
        Ok(Self { answers, stale })
    }

    /// Whether the pad or via with KIID `id` may hold copper on `layer`.
    fn on(&self, id: &str, layer: BoardLayer) -> bool {
        self.answers.get(&(id.to_string(), layer as i32))
            != Some(&kiapi::board::commands::PadstackPresence::PspNotPresent)
    }

    /// Whether `pad` holds copper on `layer`.
    fn pad_on(&self, pad: &PadCopper, layer: BoardLayer) -> bool {
        if pad.copper_layers.is_empty() {
            self.on(&pad.kiid, layer)
        } else if self.stale.contains(&pad.kiid) {
            pad.copper_layers.contains(&layer)
        } else {
            pad.copper_layers.contains(&layer) && self.on(&pad.kiid, layer)
        }
    }
}

fn kiid(id: &Option<kiapi::common::types::Kiid>) -> String {
    id.as_ref().map(|id| id.value.clone()).unwrap_or_default()
}

fn layer_label(layer: BoardLayer) -> String {
    copperpour_ipc::builders::layer_name(layer)
        .unwrap_or(layer.as_str_name())
        .to_string()
}

/// Two items share a net only when both name the same one. Unconnected
/// copper (no net) is never the same net as anything, so an unconnected pad
/// on unconnected copper still conflicts: they would be joined.
fn same_net(pad_net: &str, item_net: &str) -> bool {
    !pad_net.is_empty() && pad_net == item_net
}

pub(crate) type Point = (f64, f64);

fn point(vector: Vector2) -> Point {
    (vector.x_nm as f64, vector.y_nm as f64)
}

/// A via, track or arc of the board as the check sees it: its identity, its
/// net, and its copper as segments swept by a disk.
struct Obstacle {
    kind: &'static str,
    uuid: String,
    net: String,
    capsules: Vec<Capsule>,
}

impl Obstacle {
    fn touches_any(&self, capsules: &[Capsule]) -> bool {
        self.capsules
            .iter()
            .any(|own| capsules.iter().any(|capsule| own.touches(capsule)))
    }
}

/// The points within `radius_nm` of the segment `a`-`b`. A via is one with
/// `a == b`.
#[derive(Clone, Copy, Debug)]
struct Capsule {
    a: Point,
    b: Point,
    radius_nm: f64,
}

impl Capsule {
    /// Whether the two capsules' copper share any point. Touching counts; a
    /// gap of a nanometre does not. Boxes apart by more than the reach are
    /// rejected first, as in [`Region::touches`], since a batch is tested
    /// against every via, track and arc on its layers.
    fn touches(&self, other: &Capsule) -> bool {
        let reach = self.radius_nm + other.radius_nm + TOUCH_TOLERANCE_NM;
        let span = |capsule: &Capsule| {
            (
                (capsule.a.0.min(capsule.b.0), capsule.a.1.min(capsule.b.1)),
                (capsule.a.0.max(capsule.b.0), capsule.a.1.max(capsule.b.1)),
            )
        };
        let ((lo, hi), (other_lo, other_hi)) = (span(self), span(other));
        if other_lo.0 - reach > hi.0
            || other_hi.0 + reach < lo.0
            || other_lo.1 - reach > hi.1
            || other_hi.1 + reach < lo.1
        {
            return false;
        }
        segment_distance(self.a, self.b, other.a, other.b) <= reach
    }
}

fn net_name(net: &Option<kiapi::board::types::Net>) -> String {
    net.as_ref().map(|net| net.name.clone()).unwrap_or_default()
}

/// A via as a disk of its pad diameter on `layer`.
fn via_obstacle(via: &kiapi::board::types::Via, layer: BoardLayer) -> anyhow::Result<Obstacle> {
    let uuid = kiid(&via.id);
    let center = point(
        via.position
            .with_context(|| format!("via {uuid} has no position"))?,
    );
    let diameter = via_diameter_nm(via, layer).with_context(|| format!("via {uuid}"))?;
    Ok(Obstacle {
        kind: "via",
        net: net_name(&via.net),
        capsules: vec![Capsule {
            a: center,
            b: center,
            radius_nm: diameter / 2.0,
        }],
        uuid,
    })
}

/// The via's pad diameter on `layer`: that layer's entry, the one shape of a
/// normal padstack, or the inner-layer entry (`In1.Cu`) of a front/inner/back
/// one. Failing those, the largest it has, which can only over-report.
pub(crate) fn via_diameter_nm(
    via: &kiapi::board::types::Via,
    layer: BoardLayer,
) -> anyhow::Result<f64> {
    use kiapi::board::types::PadStackType;
    let stack = via.pad_stack.as_ref().context("no padstack")?;
    let entry_for = |wanted: BoardLayer| {
        stack
            .copper_layers
            .iter()
            .find(|entry| entry.layer == wanted as i32)
    };
    let entry = entry_for(layer).or_else(|| match PadStackType::try_from(stack.r#type) {
        Ok(PadStackType::PstNormal) => stack.copper_layers.first(),
        Ok(PadStackType::PstFrontInnerBack)
            if layer != BoardLayer::BlFCu && layer != BoardLayer::BlBCu =>
        {
            entry_for(BoardLayer::BlIn1Cu)
        }
        _ => None,
    });
    let size_of = |entry: &kiapi::board::types::PadStackLayer| {
        entry.size.map(|size| size.x_nm.max(size.y_nm))
    };
    let diameter = entry
        .and_then(size_of)
        .or_else(|| stack.copper_layers.iter().filter_map(size_of).max())
        .context("no copper size")?;
    anyhow::ensure!(diameter > 0, "copper size {diameter} nm");
    Ok(diameter as f64)
}

fn track_obstacle(track: &kiapi::board::types::Track) -> anyhow::Result<Obstacle> {
    let uuid = kiid(&track.id);
    let (Some(start), Some(end)) = (track.start, track.end) else {
        anyhow::bail!("track {uuid} has no end points");
    };
    let width = track
        .width
        .with_context(|| format!("track {uuid} has no width"))?
        .value_nm;
    Ok(Obstacle {
        kind: "track",
        net: net_name(&track.net),
        capsules: vec![Capsule {
            a: point(start),
            b: point(end),
            radius_nm: width as f64 / 2.0,
        }],
        uuid,
    })
}

fn arc_obstacle(arc: &kiapi::board::types::Arc) -> anyhow::Result<Obstacle> {
    let uuid = kiid(&arc.id);
    let (Some(start), Some(mid), Some(end)) = (arc.start, arc.mid, arc.end) else {
        anyhow::bail!("arc {uuid} lacks a start, mid or end point");
    };
    let width = arc
        .width
        .with_context(|| format!("arc {uuid} has no width"))?
        .value_nm;
    Ok(Obstacle {
        kind: "arc",
        net: net_name(&arc.net),
        capsules: arc_capsules([start, mid, end].map(point), width),
        uuid,
    })
}

/// The copper of an arc track through `points`, its start, middle and end, as
/// chords, each widened by the chord error as well as half the width, so the
/// chords cover all the copper the arc has.
fn arc_capsules(points: [Point; 3], width_nm: i64) -> Vec<Capsule> {
    let [start, mid, end] = points;
    let radius_nm = width_nm as f64 / 2.0 + ARC_CHORD_ERROR_NM;
    flatten_arc(start, mid, end)
        .windows(2)
        .map(|pair| Capsule {
            a: pair[0],
            b: pair[1],
            radius_nm,
        })
        .collect()
}

/// The points of the arc from `start` through `mid` to `end`, chords no
/// further than [`ARC_CHORD_ERROR_NM`] from it. Both ends are exact.
pub(crate) fn flatten_arc(start: Point, mid: Point, end: Point) -> Vec<Point> {
    use std::f64::consts::{FRAC_PI_2, TAU};

    // Work relative to `start`, so the products stay small.
    let (bx, by) = (mid.0 - start.0, mid.1 - start.1);
    let (cx, cy) = (end.0 - start.0, end.1 - start.1);
    let closed = cx == 0.0 && cy == 0.0;
    let chord_len = cx.hypot(cy);
    // Where `mid` stands along the line of the ends: 0 at `start`, 1 at `end`.
    let along = (bx * cx + by * cy) / (chord_len * chord_len);
    // Nearly straight: an arc `offset` off that line at `along` bulges at most
    // offset / (4 along (1 - along)), so start-mid-end is already within the
    // chord error. Never so with `mid` past an end: that arc is the long way
    // round.
    let offset = (bx * cy - by * cx).abs() / chord_len;
    if !closed && offset <= ARC_CHORD_ERROR_NM * 4.0 * along * (1.0 - along) {
        return vec![start, mid, end];
    }
    let (ux, uy, radius) = if closed {
        // A whole circle: `mid` is the far side of it.
        (bx / 2.0, by / 2.0, bx.hypot(by) / 2.0)
    } else {
        let d = 2.0 * (bx * cy - by * cx);
        let (b2, c2) = (bx * bx + by * by, cx * cx + cy * cy);
        let (ux, uy) = ((cy * b2 - by * c2) / d, (bx * c2 - cx * b2) / d);
        (ux, uy, ux.hypot(uy))
    };
    // The long way round a circle too large for KiCad's integers: KiCad 10.0.6
    // tests it as these two segments (`SHAPE_ARC::Collide`,
    // `libs/kimath/src/geometry/shape_arc.cpp:268`).
    let past_an_end = !closed && !(0.0..=1.0).contains(&along);
    if !radius.is_finite() || radius == 0.0 || (past_an_end && radius >= f64::from(i32::MAX) / 2.0)
    {
        return vec![start, mid, end];
    }
    let angle = |x: f64, y: f64| (y - uy).atan2(x - ux);
    let a0 = angle(0.0, 0.0);
    let to_mid = (angle(bx, by) - a0).rem_euclid(TAU);
    let to_end = (angle(cx, cy) - a0).rem_euclid(TAU);
    let sweep = if closed {
        TAU
    } else if to_mid <= to_end {
        to_end
    } else {
        to_end - TAU
    };
    let step = if ARC_CHORD_ERROR_NM >= radius {
        FRAC_PI_2
    } else {
        2.0 * (1.0 - ARC_CHORD_ERROR_NM / radius).acos()
    };
    let count = ((sweep.abs() / step).ceil() as usize).max(1);
    let mut points = Vec::with_capacity(count + 1);
    points.push(start);
    for index in 1..count {
        let theta = a0 + sweep * index as f64 / count as f64;
        points.push((
            start.0 + ux + radius * theta.cos(),
            start.1 + uy + radius * theta.sin(),
        ));
    }
    points.push(end);
    points
}

/// A pad's copper on one layer: an outline and its holes as closed rings of
/// points, with the chord error it carries if any of its edges were arcs.
struct Region {
    rings: Vec<Vec<Point>>,
    slack_nm: f64,
    min: Point,
    max: Point,
}

impl Region {
    fn from_polygon(polygon: &kiapi::common::types::PolygonWithHoles) -> anyhow::Result<Self> {
        let outline = polygon.outline.as_ref().context("no outline")?;
        let mut flattened_arc = false;
        let mut rings = vec![ring_points(outline, &mut flattened_arc)?];
        anyhow::ensure!(
            rings[0].len() >= 3,
            "the outline has {} points, too few to enclose copper",
            rings[0].len()
        );
        for hole in &polygon.holes {
            rings.push(ring_points(hole, &mut flattened_arc)?);
        }
        let (mut min, mut max) = (rings[0][0], rings[0][0]);
        for &(x, y) in &rings[0] {
            min = (min.0.min(x), min.1.min(y));
            max = (max.0.max(x), max.1.max(y));
        }
        Ok(Self {
            rings,
            slack_nm: if flattened_arc {
                ARC_CHORD_ERROR_NM
            } else {
                0.0
            },
            min,
            max,
        })
    }

    /// Even-odd over the outline and its holes: inside the outline and
    /// outside every hole.
    fn contains(&self, point: Point) -> bool {
        self.rings
            .iter()
            .fold(false, |inside, ring| inside != ring_contains(ring, point))
    }

    fn edges(&self) -> impl Iterator<Item = (Point, Point)> + '_ {
        self.rings.iter().flat_map(|ring| {
            ring.iter()
                .zip(ring.iter().cycle().skip(1))
                .map(|(&a, &b)| (a, b))
        })
    }

    /// Whether the capsule's copper and this region's share any point: the
    /// segment has a point inside, or comes within the radius of an edge.
    /// Touching counts; a gap of a nanometre does not.
    fn touches(&self, capsule: &Capsule) -> bool {
        let reach = capsule.radius_nm + self.slack_nm + TOUCH_TOLERANCE_NM;
        let (lo, hi) = (
            (capsule.a.0.min(capsule.b.0), capsule.a.1.min(capsule.b.1)),
            (capsule.a.0.max(capsule.b.0), capsule.a.1.max(capsule.b.1)),
        );
        if lo.0 - reach > self.max.0
            || hi.0 + reach < self.min.0
            || lo.1 - reach > self.max.1
            || hi.1 + reach < self.min.1
        {
            return false;
        }
        self.contains(capsule.a)
            || self.contains(capsule.b)
            || self
                .edges()
                .any(|(p, q)| segment_distance(p, q, capsule.a, capsule.b) <= reach)
    }

    fn touches_any(&self, capsules: &[Capsule]) -> bool {
        capsules.iter().any(|capsule| self.touches(capsule))
    }
}

/// The refusal for an outline of a centred pad, `pad` of `reference`, that
/// misses where KiCad holds the pad: KiCad answered a stale outline.
fn stale_outline(reference: &str, pad: &PadCopper, layer_name: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "KiCad's outline of {reference} pad {} on {layer_name} misses its live position; save \
         the board and reopen it in KiCad, then retry",
        pad.number
    )
}

/// Whether `(px, py)` is inside the closed `ring`, even-odd.
fn ring_contains(ring: &[Point], (px, py): Point) -> bool {
    let Some(&last) = ring.last() else {
        return false;
    };
    let mut inside = false;
    let mut previous = last;
    for &current in ring {
        let ((xi, yi), (xj, yj)) = (current, previous);
        if (yi > py) != (yj > py) && px < (xj - xi) * (py - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        previous = current;
    }
    inside
}

/// One ring's points, arcs flattened.
pub(super) fn ring_points(
    polyline: &kiapi::common::types::PolyLine,
    flattened_arc: &mut bool,
) -> anyhow::Result<Vec<Point>> {
    use kiapi::common::types::poly_line_node::Geometry;
    let mut points = Vec::with_capacity(polyline.nodes.len());
    for node in &polyline.nodes {
        match &node.geometry {
            Some(Geometry::Point(vertex)) => points.push(point(*vertex)),
            Some(Geometry::Arc(arc)) => {
                let (Some(start), Some(mid), Some(end)) = (arc.start, arc.mid, arc.end) else {
                    anyhow::bail!("an arc node lacks a start, mid or end point");
                };
                points.extend(flatten_arc(point(start), point(mid), point(end)));
                *flattened_arc = true;
            }
            None => anyhow::bail!("a node has no geometry"),
        }
    }
    Ok(points)
}

#[cfg(test)]
mod geometry_tests {
    use super::*;
    use copperpour_sexp::geometry::point_segment_distance;
    use kiapi::common::types::{PolyLine, PolyLineNode, PolygonWithHoles, poly_line_node};

    fn vector(x: i64, y: i64) -> Vector2 {
        Vector2 { x_nm: x, y_nm: y }
    }

    fn polyline(points: &[(i64, i64)]) -> PolyLine {
        PolyLine {
            nodes: points
                .iter()
                .map(|&(x, y)| PolyLineNode {
                    geometry: Some(poly_line_node::Geometry::Point(vector(x, y))),
                })
                .collect(),
            closed: true,
        }
    }

    fn region(points: &[(i64, i64)]) -> Region {
        Region::from_polygon(&PolygonWithHoles {
            outline: Some(polyline(points)),
            holes: vec![],
        })
        .unwrap()
    }

    /// An 0.8 mm square pad centred on the origin.
    fn square_pad() -> Region {
        region(&[
            (-400_000, -400_000),
            (400_000, -400_000),
            (400_000, 400_000),
            (-400_000, 400_000),
        ])
    }

    fn via(x: f64, y: f64, diameter: f64) -> Capsule {
        Capsule {
            a: (x, y),
            b: (x, y),
            radius_nm: diameter / 2.0,
        }
    }

    fn track(a: Point, b: Point, width: f64) -> Capsule {
        Capsule {
            a,
            b,
            radius_nm: width / 2.0,
        }
    }

    #[test]
    fn a_via_over_a_pad_edge_overlaps_it() {
        assert!(square_pad().touches(&via(600_000.0, 0.0, 600_000.0)));
        assert!(
            square_pad().touches(&via(0.0, 0.0, 600_000.0)),
            "fully on the pad"
        );
    }

    #[test]
    fn a_via_just_touching_a_pad_counts_and_one_a_nanometre_clear_does_not() {
        assert!(square_pad().touches(&via(700_000.0, 0.0, 600_000.0)));
        assert!(!square_pad().touches(&via(700_001.0, 0.0, 600_000.0)));
        // At a corner, the distance is to the corner itself.
        let diagonal = 400_000.0 + 300_000.0 / std::f64::consts::SQRT_2;
        assert!(square_pad().touches(&via(diagonal, diagonal, 600_000.0)));
        assert!(!square_pad().touches(&via(diagonal + 1.0, diagonal + 1.0, 600_000.0)));
    }

    #[test]
    fn copper_touches_copper_at_their_half_widths_and_not_a_nanometre_further() {
        let along = track((0.0, 0.0), (1e6, 0.0), 250_000.0);
        let beside = |y: f64| track((0.0, y), (1e6, y), 250_000.0);
        assert!(along.touches(&beside(250_000.0)), "touching");
        assert!(!along.touches(&beside(250_001.0)), "near miss");
        // A via past a track's end reaches it at the track's round end.
        assert!(along.touches(&via(1_425_000.0, 0.0, 600_000.0)));
        assert!(!along.touches(&via(1_425_001.0, 0.0, 600_000.0)));
        // Off the end's corner the boxes meet and the copper need not: 424 264
        // nm from the end touches, 425 678 nm does not.
        assert!(along.touches(&via(1_300_000.0, 300_000.0, 600_000.0)));
        assert!(!along.touches(&via(1_301_000.0, 301_000.0, 600_000.0)));
    }

    #[test]
    fn a_planned_via_is_on_each_layer_of_its_span_and_no_other() {
        let blind = PlannedCopper::via(
            "vias[0]".to_string(),
            (0, 0),
            600_000,
            (BoardLayer::BlFCu, BoardLayer::BlIn2Cu),
            "NET_A",
        );
        for layer in [BoardLayer::BlFCu, BoardLayer::BlIn1Cu, BoardLayer::BlIn2Cu] {
            assert!(blind.on(layer), "{layer:?}");
        }
        for layer in [BoardLayer::BlIn3Cu, BoardLayer::BlBCu] {
            assert!(!blind.on(layer), "{layer:?}");
        }
    }

    /// A via with a larger pad on the back is tested there at that size (#2154).
    #[test]
    fn a_planned_via_has_each_layers_own_size() {
        let sizes = |via: &kiapi::board::types::Via| {
            let message = copperpour_ipc::builders::pack_any(via, "kiapi.board.types.Via");
            PlannedCopper::from_message("copy 0".to_string(), &message)
                .unwrap()
                .iter()
                .map(|item| (item.span, item.capsules[0].radius_nm))
                .collect::<Vec<_>>()
        };
        let mut via = copperpour_ipc::builders::build_via("NET_A", 1, 0.0, 0.0, 0.3, 0.5);
        let through = (BoardLayer::BlFCu, BoardLayer::BlBCu);
        assert_eq!(sizes(&via), [(through, 250_000.0)]);

        let stack = via.pad_stack.as_mut().unwrap();
        stack.r#type = kiapi::board::types::PadStackType::PstFrontInnerBack as i32;
        for (layer, size) in [(BoardLayer::BlIn1Cu, 0.5), (BoardLayer::BlBCu, 1.0)] {
            let mut entry = stack.copper_layers[0].clone();
            entry.layer = layer as i32;
            entry.size = Some(copperpour_ipc::builders::vec2(size, size));
            stack.copper_layers.push(entry);
        }
        let front = (BoardLayer::BlFCu, BoardLayer::BlIn30Cu);
        let back = (BoardLayer::BlBCu, BoardLayer::BlBCu);
        assert_eq!(sizes(&via), [(front, 250_000.0), (back, 500_000.0)]);
    }

    #[test]
    fn a_track_touches_a_pad_at_half_its_width_and_not_a_nanometre_further() {
        let alongside = |y: f64| track((-1e6, y), (1e6, y), 250_000.0);
        assert!(square_pad().touches(&alongside(500_000.0)));
        assert!(square_pad().touches(&alongside(525_000.0)), "touching");
        assert!(!square_pad().touches(&alongside(525_001.0)), "near miss");
        // A track ending short of the pad still reaches it with its round end.
        let ending = |x: f64| track((2e6, 0.0), (x, 0.0), 250_000.0);
        assert!(square_pad().touches(&ending(525_000.0)));
        assert!(!square_pad().touches(&ending(525_001.0)));
        assert!(
            square_pad().touches(&ending(-2e6)),
            "crossing right through"
        );
    }

    /// The case point sampling missed (#96): a 45° track crossing a rotated
    /// pad, with no vertex of either inside the other. The pad is KiCad's own
    /// outline of R1's pad 1 at 45°.
    #[test]
    fn a_45_degree_track_crossing_a_rotated_pad_with_no_vertex_inside_overlaps() {
        let rotated = kiapi::board::commands::PadShapeAsPolygonResponse::decode(
            include_bytes!(
                "../../../copperpour-core/tests/fixtures/issue_96_polygons_case2_rot45_F_Cu.ipc.bin"
            )
            .as_slice(),
        )
        .unwrap();
        let pad = Region::from_polygon(&rotated.polygons[0]).unwrap();
        let centre = ((pad.min.0 + pad.max.0) / 2.0, (pad.min.1 + pad.max.1) / 2.0);
        for (dx, dy) in [(1.0, 1.0), (1.0, -1.0)] {
            let reach = 2e6;
            let crossing = track(
                (centre.0 - reach * dx, centre.1 - reach * dy),
                (centre.0 + reach * dx, centre.1 + reach * dy),
                100_000.0,
            );
            assert!(!pad.contains(crossing.a) && !pad.contains(crossing.b));
            assert!(
                pad.rings[0].iter().all(|&vertex| point_segment_distance(
                    vertex, crossing.a, crossing.b
                ) > crossing.radius_nm),
                "no pad vertex lies on the track"
            );
            assert!(pad.touches(&crossing), "direction ({dx}, {dy})");
        }
    }

    #[test]
    fn copper_in_a_pads_hole_is_not_on_its_copper() {
        let ring = Region::from_polygon(&PolygonWithHoles {
            outline: Some(polyline(&[
                (-1_000_000, -1_000_000),
                (1_000_000, -1_000_000),
                (1_000_000, 1_000_000),
                (-1_000_000, 1_000_000),
            ])),
            holes: vec![polyline(&[
                (-500_000, -500_000),
                (500_000, -500_000),
                (500_000, 500_000),
                (-500_000, 500_000),
            ])],
        })
        .unwrap();
        assert!(!ring.contains((0.0, 0.0)));
        assert!(ring.contains((750_000.0, 0.0)));
        assert!(!ring.touches(&via(0.0, 0.0, 200_000.0)));
        assert!(
            ring.touches(&via(0.0, 0.0, 1_000_000.0)),
            "reaching the hole's edge"
        );
    }

    #[test]
    fn only_the_same_named_net_is_the_same_net() {
        assert!(same_net("NET_C", "NET_C"));
        assert!(!same_net("NET_A", "NET_C"));
        assert!(!same_net("", "NET_C"));
        assert!(!same_net("", ""), "unconnected copper is no net");
    }

    /// An arc whose chord is far from the pad but whose copper bows onto it.
    fn bowing_arc(mid_y: i64) -> Obstacle {
        arc_obstacle(&kiapi::board::types::Arc {
            id: Some(kiapi::common::types::Kiid {
                value: "arc".into(),
            }),
            start: Some(vector(-2_000_000, 2_000_000)),
            mid: Some(vector(0, mid_y)),
            end: Some(vector(2_000_000, 2_000_000)),
            width: Some(kiapi::common::types::Distance { value_nm: 250_000 }),
            ..Default::default()
        })
        .unwrap()
    }

    #[test]
    fn an_arc_track_is_tested_along_its_curve_not_its_chord() {
        // With its mid at y = 600 000 the arc's copper reaches y = 475 000,
        // inside the pad's edge at y = 500 000; at 700 000 it stops 75 µm
        // short. The chord, at y = 2 000 000, is far from the pad either way.
        let pad = region(&[
            (-400_000, 0),
            (400_000, 0),
            (400_000, 500_000),
            (-400_000, 500_000),
        ]);
        assert!(pad.touches_any(&bowing_arc(600_000).capsules));
        assert!(
            !pad.touches_any(&bowing_arc(700_000).capsules),
            "75 µm clear"
        );
    }

    /// A pad reaching 10 nm into an arc track's copper, where the arc is
    /// furthest from its chords, still overlaps: the chords are widened by
    /// the chord error.
    #[test]
    fn an_arc_tracks_chords_never_hide_an_overlap_between_them() {
        let (radius, width) = (5_000_000.0f64, 250_000.0);
        let on_circle =
            |angle: f64| vector((radius * angle.cos()) as i64, (radius * angle.sin()) as i64);
        let track = arc_obstacle(&kiapi::board::types::Arc {
            id: Some(kiapi::common::types::Kiid {
                value: "arc".into(),
            }),
            start: Some(on_circle(-std::f64::consts::FRAC_PI_4)),
            mid: Some(on_circle(0.0)),
            end: Some(on_circle(std::f64::consts::FRAC_PI_4)),
            width: Some(kiapi::common::types::Distance {
                value_nm: width as i64,
            }),
            ..Default::default()
        })
        .unwrap();
        // Halfway between two chord ends, and a square pad there whose inner
        // edge lies 10 nm inside the arc's outer edge.
        let (a, b) = (track.capsules[0].a, track.capsules[0].b);
        let theta = (a.1.atan2(a.0) + b.1.atan2(b.0)) / 2.0;
        let (half, inner) = (100_000.0, radius + width / 2.0 - 10.0);
        let (radial, tangent) = ((theta.cos(), theta.sin()), (-theta.sin(), theta.cos()));
        let corner = |r: f64, t: f64| (r * radial.0 + t * tangent.0, r * radial.1 + t * tangent.1);
        let rings = vec![vec![
            corner(inner, -half),
            corner(inner + 2.0 * half, -half),
            corner(inner + 2.0 * half, half),
            corner(inner, half),
        ]];
        let (xs, ys): (Vec<f64>, Vec<f64>) = rings[0].iter().copied().unzip();
        let pad = Region {
            min: (
                xs.iter().copied().fold(f64::INFINITY, f64::min),
                ys.iter().copied().fold(f64::INFINITY, f64::min),
            ),
            max: (
                xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            ),
            rings,
            slack_nm: 0.0,
        };
        assert!(pad.touches_any(&track.capsules));
        // The chords alone, at half the width, stop short: the test needs the
        // widening.
        let bare: Vec<Capsule> = track
            .capsules
            .iter()
            .map(|capsule| Capsule {
                radius_nm: width / 2.0,
                ..*capsule
            })
            .collect();
        assert!(!pad.touches_any(&bare));
    }

    #[test]
    fn flattened_arcs_stay_within_the_chord_error_and_follow_the_mid_point() {
        let radius = 5_000_000.0;
        let on_circle = |angle: f64| (radius * angle.cos(), radius * angle.sin());
        let (start, mid, end) = (on_circle(0.0), on_circle(0.6), on_circle(1.2));
        let points = flatten_arc(start, mid, end);
        assert_eq!((points[0], points[points.len() - 1]), (start, end));
        for pair in points.windows(2) {
            for point in [pair[0], pair[1]] {
                assert!((point.0.hypot(point.1) - radius).abs() < 1e-3);
            }
            let chord_mid = ((pair[0].0 + pair[1].0) / 2.0, (pair[0].1 + pair[1].1) / 2.0);
            let sagitta = radius - chord_mid.0.hypot(chord_mid.1);
            assert!(sagitta <= ARC_CHORD_ERROR_NM + 1e-6, "{sagitta}");
        }
        // The short way round, through `mid`, not the 5.1 rad complement.
        assert!(points.len() < 200, "{}", points.len());
        let nearest_to_mid = points
            .windows(2)
            .map(|pair| point_segment_distance(mid, pair[0], pair[1]))
            .fold(f64::INFINITY, f64::min);
        assert!(nearest_to_mid <= ARC_CHORD_ERROR_NM);
    }

    /// Each `mid` is within 100 nm of the line through the ends, but only one
    /// halfway along makes a flat arc.
    #[test]
    fn a_mid_near_the_line_of_the_ends_does_not_hide_the_bulge() {
        let bulge = |mid: Point, end: Point| {
            let points = flatten_arc((0.0, 0.0), mid, end);
            assert_eq!((points[0], points[points.len() - 1]), ((0.0, 0.0), end));
            let bulge = points.iter().map(|point| point.1.abs()).fold(0.0, f64::max);
            (bulge, points.len())
        };
        let mm = 1_000_000.0;
        assert_eq!(bulge((5.0 * mm, 90.0), (10.0 * mm, 0.0)), (90.0, 3));
        // Beside `start`: a radius of 55.5 mm, 0.23 mm off the line at halfway.
        let (beside_start, _) = bulge((1_000.0, 90.0), (10.0 * mm, 0.0));
        assert!(
            (0.22..0.24).contains(&(beside_start / mm)),
            "{beside_start}"
        );
        // Past `end`: the long way round a circle of 100 mm radius.
        let (past_end, _) = bulge((0.2 * mm, 100.0), (0.1 * mm, 0.0));
        assert!((199.0..201.0).contains(&(past_end / mm)), "{past_end}");
        // The same on a circle of 1 km radius: as KiCad tests it.
        assert_eq!(bulge((20.0 * mm, 100.0), (10.0 * mm, 0.0)), (100.0, 3));
    }

    /// A round pad made of two arc nodes: a via touching the true circle
    /// between two chord ends still counts.
    #[test]
    fn a_pad_outline_of_arcs_never_hides_an_overlap_between_its_chords() {
        let arc = |start: (i64, i64), mid: (i64, i64), end: (i64, i64)| PolyLineNode {
            geometry: Some(poly_line_node::Geometry::Arc(
                kiapi::common::types::ArcStartMidEnd {
                    start: Some(vector(start.0, start.1)),
                    mid: Some(vector(mid.0, mid.1)),
                    end: Some(vector(end.0, end.1)),
                },
            )),
        };
        let disc = Region::from_polygon(&PolygonWithHoles {
            outline: Some(PolyLine {
                nodes: vec![
                    arc((500_000, 0), (0, 500_000), (-500_000, 0)),
                    arc((-500_000, 0), (0, -500_000), (500_000, 0)),
                ],
                closed: true,
            }),
            holes: vec![],
        })
        .unwrap();
        assert_eq!(disc.slack_nm, ARC_CHORD_ERROR_NM);
        assert!(disc.contains((0.0, 0.0)));
        let angle = 0.3f64;
        let at = |distance: f64| via(distance * angle.cos(), distance * angle.sin(), 600_000.0);
        assert!(disc.touches(&at(800_000.0)), "touching the true circle");
        assert!(!disc.touches(&at(800_000.0 + 2.0 * ARC_CHORD_ERROR_NM)));
    }

    /// A pad outline's arc nodes are mirrored end for end, as its points are.
    #[test]
    fn a_mirror_carries_arc_nodes_with_the_outline() {
        let arc = PolyLineNode {
            geometry: Some(poly_line_node::Geometry::Arc(
                kiapi::common::types::ArcStartMidEnd {
                    start: Some(vector(1, 10)),
                    mid: Some(vector(2, 20)),
                    end: Some(vector(3, 30)),
                },
            )),
        };
        let mut polygon = PolygonWithHoles {
            outline: Some(PolyLine {
                nodes: vec![arc],
                closed: true,
            }),
            holes: vec![polyline(&[(4, 40)])],
        };
        mirror_polygon(&mut polygon, 100);
        let Some(poly_line_node::Geometry::Arc(arc)) =
            &polygon.outline.as_ref().unwrap().nodes[0].geometry
        else {
            panic!("{polygon:?}");
        };
        assert_eq!(
            (arc.start, arc.mid, arc.end),
            (
                Some(vector(1, 190)),
                Some(vector(2, 180)),
                Some(vector(3, 170))
            )
        );
        assert_eq!(polygon.holes[0], polyline(&[(4, 160)]));
    }

    #[test]
    fn the_options_default_to_false_and_refuse_a_non_boolean() {
        let options = CheckOptions::from_args(&json!({ "dry_run": null })).unwrap();
        assert!(!options.dry_run && !options.allow_copper_conflicts);
        let options =
            CheckOptions::from_args(&json!({ "dry_run": true, "allow_copper_conflicts": true }))
                .unwrap();
        assert!(options.dry_run && options.allow_copper_conflicts);
        let refused = CheckOptions::from_args(&json!({ "allow_copper_conflicts": "yes" }))
            .err()
            .unwrap();
        let text = match &refused.content[0] {
            ToolContent::Text { text } => text.clone(),
            other => panic!("{other:?}"),
        };
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], "allow_copper_conflicts");
    }

    /// An applied response's own warning follows the allowed conflicts'.
    #[test]
    fn an_allowed_conflict_keeps_the_responses_own_warning() {
        let check = PlacementCheck {
            poses: Vec::new(),
            conflicts: vec![CopperConflict {
                reference: "R1".to_string(),
                pad: "1".to_string(),
                pad_net: "NET_A".to_string(),
                layer: "F.Cu".to_string(),
                item_kind: "track",
                item_uuid: "t".to_string(),
                item_net: "NET_B".to_string(),
            }],
            pad_count: 1,
            layers: vec!["F.Cu".to_string()],
            via_count: 0,
            track_count: 1,
            arc_count: 0,
            moved: None,
        };
        let warning = |response: Value| {
            let result = check.applied_result(response);
            let ToolContent::Text { text } = &result.content[0] else {
                panic!("{result:?}");
            };
            let body: Value = serde_json::from_str(text).unwrap();
            body["warning"].as_str().unwrap().to_string()
        };
        let alone = warning(json!({}));
        assert!(
            alone.starts_with("Applied with 1 copper conflict "),
            "{alone}"
        );
        assert_eq!(
            warning(json!({ "warning": "And more." })),
            format!("{alone} And more.")
        );
    }
}

/// The transform the check moves KiCad's `before` outlines by, against
/// KiCad's own outlines at the planned poses (`issue_96_ipc.README.md`,
/// `issue_96_layers_ipc.README.md`), and the poses it plans.
#[cfg(test)]
mod transform_evidence_tests {
    use super::*;
    use kiapi::board::commands::PadShapeAsPolygonResponse;

    const R1_PADS: [&str; 2] = [
        "868530b1-e4d1-41a1-9f30-416b9442cd39",
        "82783ffe-437f-4e7a-a719-240bb65baadd",
    ];

    fn r1() -> kiapi::board::types::FootprintInstance {
        kiapi::common::commands::GetItemsResponse::decode(
            include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_footprints.ipc.bin")
                .as_slice(),
        )
        .unwrap()
        .items
        .iter()
        .map(|item| kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap())
        .find(|footprint| footprint_reference(footprint) == "R1")
        .unwrap()
    }

    fn outline(
        response: &PadShapeAsPolygonResponse,
        pad: &str,
    ) -> kiapi::common::types::PolygonWithHoles {
        let index = response.pads.iter().position(|id| id.value == pad).unwrap();
        response.polygons[index].clone()
    }

    fn vertices(polygon: &kiapi::common::types::PolygonWithHoles) -> Vec<(i64, i64)> {
        use kiapi::common::types::poly_line_node::Geometry;
        polygon
            .outline
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .map(|node| match node.geometry {
                Some(Geometry::Point(point)) => (point.x_nm, point.y_nm),
                ref other => panic!("KiCad sent {other:?}"),
            })
            .collect()
    }

    /// The same closed ring within `tolerance_nm` on each axis, wherever
    /// either starts.
    fn same_ring(ours: &[(i64, i64)], kicad: &[(i64, i64)], tolerance_nm: i64) -> bool {
        ours.len() == kicad.len()
            && (0..kicad.len()).any(|shift| {
                ours.iter().enumerate().all(|(index, &(x, y))| {
                    let (kx, ky) = kicad[(index + shift) % kicad.len()];
                    (x - kx).abs() <= tolerance_nm && (y - ky).abs() <= tolerance_nm
                })
            })
    }

    /// R1 at (110, 95), 45°, flipped to B.Cu by KiCad's `FlipItems`
    /// (`issue_261_flip.README.md`): the planned pose is the one KiCad then
    /// holds, and each pad's F.Cu outline mirrored about the anchor is centred
    /// where KiCad then holds the pad. KiCad's own outlines after a flip are
    /// stale, so the pad positions are the evidence.
    #[test]
    fn flipped_outlines_land_where_kicad_puts_the_pads() {
        let before = PadShapeAsPolygonResponse::decode(
            include_bytes!(
                "../../../copperpour-core/tests/fixtures/issue_261_flip_polygons_before_F_Cu.ipc.bin"
            )
            .as_slice(),
        )
        .unwrap();
        let r1 = |bytes: &[u8]| {
            kiapi::common::commands::GetItemsResponse::decode(bytes)
                .unwrap()
                .items
                .iter()
                .map(|item| {
                    kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap()
                })
                .find(|footprint| footprint_reference(footprint) == "R1")
                .unwrap()
        };
        let held = r1(include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_261_flip_footprints.ipc.bin"
        ));
        let flipped = r1(include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_261_flip_footprints_after.ipc.bin"
        ));
        let request = PoseRequest::Flip {
            reference: "R1".to_string(),
            kiid: kiid(&held.id),
            layer: BoardLayer::BlBCu,
        };
        let pose = plan_poses(
            std::slice::from_ref(&held),
            &[request],
            FootprintLocks::Include,
        )
        .unwrap()
        .remove(0);
        assert_eq!(
            pose.target,
            Pose {
                layer: BoardLayer::try_from(flipped.layer).ok(),
                ..Pose::held_by(&flipped)
            }
        );
        assert_eq!(pose.target.rotation_deg, -45.0);
        let axis_nm = pose.mirror_about_y_nm.unwrap();
        let centre = |polygon: &kiapi::common::types::PolygonWithHoles| {
            let ring = vertices(polygon);
            let (xs, ys): (Vec<i64>, Vec<i64>) = ring.into_iter().unzip();
            (
                (xs.iter().min().unwrap() + xs.iter().max().unwrap()) / 2,
                (ys.iter().min().unwrap() + ys.iter().max().unwrap()) / 2,
            )
        };
        let pads: Vec<kiapi::board::types::Pad> = flipped
            .definition
            .unwrap()
            .items
            .iter()
            .filter(|item| any_is(item, "kiapi.board.types.Pad"))
            .map(|item| kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap())
            .collect();
        for pad in R1_PADS {
            let at = pads
                .iter()
                .find(|held| held.id.as_ref().unwrap().value == pad)
                .and_then(|held| held.position)
                .unwrap();
            let mut mirrored = outline(&before, pad);
            mirror_polygon(&mut mirrored, axis_nm);
            let (x, y) = centre(&mirrored);
            assert!(
                (x - at.x_nm).abs() <= 2 && (y - at.y_nm).abs() <= 2,
                "pad {pad}: mirrored outline centred at ({x}, {y}), KiCad holds it at {at:?}"
            );
            // The test can tell the sides apart: the unflipped outline is not there.
            let (_, y) = centre(&outline(&before, pad));
            assert!((y - at.y_nm).abs() > 1_000_000, "pad {pad}");
        }
    }

    #[test]
    fn moved_outlines_match_kicads_own_at_the_planned_pose() {
        let before = PadShapeAsPolygonResponse::decode(
            include_bytes!(
                "../../../copperpour-core/tests/fixtures/issue_96_polygons_before_F_Cu.ipc.bin"
            )
            .as_slice(),
        )
        .unwrap();
        let r1 = r1();
        let poses: [(&[u8], f64); 3] = [
            (
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_polygons_case2_F_Cu.ipc.bin"
                ),
                0.0,
            ),
            (
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_polygons_case2_rot90_F_Cu.ipc.bin"
                ),
                90.0,
            ),
            (
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_polygons_case2_rot45_F_Cu.ipc.bin"
                ),
                45.0,
            ),
        ];
        for (capture, rotation) in poses {
            let kicad = PadShapeAsPolygonResponse::decode(capture).unwrap();
            let xforms = placement_xforms(&r1, vec2(120.825, 100.0), rotation);
            for pad in R1_PADS {
                let mut moved = outline(&before, pad);
                for xform in &xforms {
                    transform_polygon(&mut moved, xform);
                }
                let (ours, theirs) = (vertices(&moved), vertices(&outline(&kicad, pad)));
                assert!(
                    same_ring(&ours, &theirs, 2),
                    "pad {pad} at {rotation}°:\n ours  {ours:?}\n KiCad {theirs:?}"
                );
                // The test can tell poses apart: the pre-move outline is not it.
                assert!(!same_ring(&vertices(&outline(&before, pad)), &theirs, 2));
            }
        }
    }

    /// The four-layer board's footprints as KiCad 10.0.8 holds them
    /// (`issue_96_layers_ipc.README.md`): R1 at (110, 95) 0°, R3 at
    /// (110, 105) 90°, and two R4s.
    fn layers_footprints() -> Vec<kiapi::board::types::FootprintInstance> {
        kiapi::common::commands::GetItemsResponse::decode(
            include_bytes!(
                "../../../copperpour-core/tests/fixtures/issue_96_layers_footprints.ipc.bin"
            )
            .as_slice(),
        )
        .unwrap()
        .items
        .iter()
        .map(|item| kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap())
        .collect()
    }

    fn move_to(reference: &str, x_mm: f64, y_mm: f64) -> PoseRequest {
        PoseRequest::Move {
            reference: reference.to_string(),
            x_mm,
            y_mm,
        }
    }

    /// A locked footprint with no reference, pinned by KIID for a flip, is
    /// named by its KIID in the `LockedFootprints` refusal (#2168).
    #[test]
    fn locked_empty_reference_flip_names_its_kiid() {
        let held = kiapi::board::types::FootprintInstance {
            id: Some(Kiid {
                value: "kiid-unreferenced-locked".to_string(),
            }),
            locked: kiapi::common::types::LockedState::LsLocked as i32,
            ..Default::default()
        };
        let request = PoseRequest::Flip {
            reference: String::new(),
            kiid: "kiid-unreferenced-locked".to_string(),
            layer: BoardLayer::BlBCu,
        };
        let Err(err) = plan_poses(
            std::slice::from_ref(&held),
            &[request],
            FootprintLocks::Refuse("flip_component"),
        ) else {
            panic!("expected locked refusal");
        };
        let refusal = PreflightRefusal::from_error(&err).expect("PreflightRefusal");
        assert_eq!(
            refusal.cause,
            PreflightCause::LockedFootprints {
                references: vec!["kiid-unreferenced-locked".to_string()],
            }
        );
        assert!(refusal.reason.contains("kiid-unreferenced-locked"));
    }

    /// `move_component` changes the position only: R3, which KiCad holds at
    /// 90°, is planned at 90° at its new position, not at 0°.
    #[test]
    fn a_move_keeps_the_rotation_kicad_holds() {
        let poses = plan_poses(
            &layers_footprints(),
            &[move_to("R3", 175.0, 90.0)],
            FootprintLocks::Include,
        )
        .unwrap();
        assert_eq!(
            poses[0].current,
            Pose {
                position: vec2(110.0, 105.0),
                rotation_deg: 90.0,
                layer: None,
            }
        );
        assert_eq!(
            poses[0].target,
            Pose {
                position: vec2(175.0, 90.0),
                rotation_deg: 90.0,
                layer: None,
            }
        );
    }

    /// Spots A-E move R1 (held at 0°) and spot F moves R3 (held at 90°),
    /// each as `move_component` plans it. KiCad's `before` outlines carried
    /// by the planned transforms match KiCad's own outlines with the
    /// footprint moved there (measured: 0 nm, and 1 nm at A, where `mm_to_nm`
    /// truncates 130.825 mm to 130 824 999 nm), so F also shows the held 90°
    /// is what a move keeps.
    #[test]
    fn moved_outlines_match_kicads_own_on_the_four_layer_board() {
        let before = PadShapeAsPolygonResponse::decode(
            include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_layers_polygons_before_F_Cu.ipc.bin")
                .as_slice(),
        )
        .unwrap();
        let footprints = layers_footprints();
        let spots: [(&str, &str, f64, &[u8]); 6] = [
            (
                "A",
                "R1",
                130.825,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_layers_polygons_A_F_Cu.ipc.bin"
                ),
            ),
            (
                "B",
                "R1",
                140.825,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_layers_polygons_B_F_Cu.ipc.bin"
                ),
            ),
            (
                "C",
                "R1",
                146.825,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_layers_polygons_C_F_Cu.ipc.bin"
                ),
            ),
            (
                "D",
                "R1",
                155.825,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_layers_polygons_D_F_Cu.ipc.bin"
                ),
            ),
            (
                "E",
                "R1",
                165.825,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_layers_polygons_E_F_Cu.ipc.bin"
                ),
            ),
            (
                "F",
                "R3",
                175.0,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_layers_polygons_F_F_Cu.ipc.bin"
                ),
            ),
        ];
        for (spot, reference, x, capture) in spots {
            let kicad = PadShapeAsPolygonResponse::decode(capture).unwrap();
            let poses = plan_poses(
                &footprints,
                &[move_to(reference, x, 90.0)],
                FootprintLocks::Include,
            )
            .unwrap();
            assert_eq!(poses[0].pads.len(), 2, "spot {spot}");
            for pad in &poses[0].pads {
                let mut moved = outline(&before, &pad.kiid);
                for xform in &poses[0].xforms {
                    transform_polygon(&mut moved, xform);
                }
                let (ours, theirs) = (vertices(&moved), vertices(&outline(&kicad, &pad.kiid)));
                assert!(
                    same_ring(&ours, &theirs, 2),
                    "spot {spot}, {reference} pad {}:\n ours  {ours:?}\n KiCad {theirs:?}",
                    pad.number
                );
                assert!(!same_ring(
                    &vertices(&outline(&before, &pad.kiid)),
                    &theirs,
                    2
                ));
            }
        }
    }
}

/// The placement tools through served `tools/call`, against a KiCad double that
/// replays KiCad 10.0.8's recorded answers for the #96 repro board
/// (`issue_96_ipc.README.md`).
#[cfg(test)]
mod served_tests {
    use crate::mcp::handler::McpHandler;
    use crate::test_support::MockIpcServer;
    use crate::tools::pcb_board::board_mock::{
        ItemStore, item_responder, spawn_kicad_holding_board_with_reply_override,
    };
    use copperpour_ipc::builders::{any_type_name, pack_any};
    use copperpour_ipc::proto::kiapi;
    use kiapi::board::commands as board_commands;
    use kiapi::board::types::BoardLayer;
    use kiapi::common::types::KiCadObjectType as Kot;
    use prost::Message;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    const FOOTPRINTS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_footprints.ipc.bin");
    const TRACKS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_tracks.ipc.bin");
    const VIAS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_vias.ipc.bin");
    const ARCS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_arcs.ipc.bin");
    const ENABLED_LAYERS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_enabled_layers.ipc.bin");
    const PRESENCE: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_presence.ipc.bin");
    const OUTLINES_F_CU: &[u8] = include_bytes!(
        "../../../copperpour-core/tests/fixtures/issue_96_polygons_before_F_Cu.ipc.bin"
    );
    const OUTLINES_B_CU: &[u8] = include_bytes!(
        "../../../copperpour-core/tests/fixtures/issue_96_polygons_before_B_Cu.ipc.bin"
    );
    const BOARD: &str = include_str!("../../../copperpour-core/tests/fixtures/issue_96.kicad_pcb");

    // The repro board's copper, as KiCad names it.
    const LONE_VIA: &str = "424e71ba-90b9-4287-835a-410e3510db12";
    const TIED_VIA: &str = "df431fc3-7c5e-4772-b3f8-33744514f439";
    const R2_TRACK: &str = "0335fe60-230b-4695-95ac-698836799eeb";
    const STUB: &str = "3236141c-2c15-4b0f-9c9f-b39f826067c1";
    const TIED_TRACK: &str = "e86c73df-a536-483a-8c1e-cf0b7f96cf64";

    /// One board's recorded KiCad answers, as [`replay_from`] serves them.
    struct Capture {
        /// The file name KiCad holds the board under.
        board_name: &'static str,
        board: &'static str,
        footprints: &'static [u8],
        tracks: &'static [u8],
        vias: &'static [u8],
        arcs: &'static [u8],
        enabled_layers: &'static [u8],
        presence: &'static [u8],
        /// `GetPadShapeAsPolygon` for every pad as placed, by layer.
        outlines: &'static [(BoardLayer, &'static [u8])],
    }

    /// The #96 repro board (`issue_96_ipc.README.md`).
    static ISSUE_96: Capture = Capture {
        board_name: "issue_96.kicad_pcb",
        board: BOARD,
        footprints: FOOTPRINTS,
        tracks: TRACKS,
        vias: VIAS,
        arcs: ARCS,
        enabled_layers: ENABLED_LAYERS,
        presence: PRESENCE,
        outlines: &[
            (BoardLayer::BlFCu, OUTLINES_F_CU),
            (BoardLayer::BlBCu, OUTLINES_B_CU),
        ],
    };

    /// The four-layer board with copper on B.Cu, blind vias and arc tracks
    /// (`issue_96_layers_ipc.README.md`).
    static LAYERS: Capture = Capture {
        board_name: "issue_96_layers.kicad_pcb",
        board: include_str!("../../../copperpour-core/tests/fixtures/issue_96_layers.kicad_pcb"),
        footprints: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_96_layers_footprints.ipc.bin"
        ),
        tracks: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_96_layers_tracks.ipc.bin"
        ),
        vias: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_96_layers_vias.ipc.bin"
        ),
        arcs: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_96_layers_arcs.ipc.bin"
        ),
        enabled_layers: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_96_layers_enabled_layers.ipc.bin"
        ),
        presence: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_96_layers_presence.ipc.bin"
        ),
        outlines: &[
            (
                BoardLayer::BlFCu,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_layers_polygons_before_F_Cu.ipc.bin"
                ),
            ),
            (
                BoardLayer::BlIn1Cu,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_layers_polygons_before_In1_Cu.ipc.bin"
                ),
            ),
            (
                BoardLayer::BlIn2Cu,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_layers_polygons_before_In2_Cu.ipc.bin"
                ),
            ),
            (
                BoardLayer::BlBCu,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_96_layers_polygons_before_B_Cu.ipc.bin"
                ),
            ),
        ],
    };

    /// R1 flipped F.Cu → B.Cu by KiCad's native `FlipItems` and captured
    /// live, before any save (`issue_1287_flip.README.md`): the footprint
    /// and its pads' layer lists are on B.Cu, but presence still answers
    /// F.Cu present and B.Cu not present.
    static FLIPPED: Capture = Capture {
        board_name: "issue_1287_flip.kicad_pcb",
        board: include_str!("../../../copperpour-core/tests/fixtures/issue_1287_flip.kicad_pcb"),
        footprints: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_1287_footprints.ipc.bin"
        ),
        tracks: include_bytes!("../../../copperpour-core/tests/fixtures/issue_1287_tracks.ipc.bin"),
        vias: include_bytes!("../../../copperpour-core/tests/fixtures/issue_1287_vias.ipc.bin"),
        arcs: include_bytes!("../../../copperpour-core/tests/fixtures/issue_1287_arcs.ipc.bin"),
        enabled_layers: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_1287_enabled_layers.ipc.bin"
        ),
        presence: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_1287_presence.ipc.bin"
        ),
        outlines: &[
            (
                BoardLayer::BlFCu,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_1287_polygons_before_F_Cu.ipc.bin"
                ),
            ),
            (
                BoardLayer::BlBCu,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_1287_polygons_before_B_Cu.ipc.bin"
                ),
            ),
        ],
    };

    /// R1 turned to 45° over a NET_C via and a B.Cu NET_C track that its
    /// pads land on when flipped (`issue_261_flip.README.md`).
    static FLIP_261: Capture = Capture {
        board_name: "issue_261_flip.kicad_pcb",
        board: include_str!("../../../copperpour-core/tests/fixtures/issue_261_flip.kicad_pcb"),
        footprints: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_261_flip_footprints.ipc.bin"
        ),
        tracks: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_261_flip_tracks.ipc.bin"
        ),
        vias: include_bytes!("../../../copperpour-core/tests/fixtures/issue_261_flip_vias.ipc.bin"),
        arcs: include_bytes!("../../../copperpour-core/tests/fixtures/issue_261_flip_arcs.ipc.bin"),
        enabled_layers: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_261_flip_enabled_layers.ipc.bin"
        ),
        presence: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_261_flip_presence.ipc.bin"
        ),
        outlines: &[(
            BoardLayer::BlFCu,
            include_bytes!(
                "../../../copperpour-core/tests/fixtures/issue_261_flip_polygons_before_F_Cu.ipc.bin"
            ),
        )],
    };

    /// The same board right after KiCad flipped R1 to B.Cu: R1 is held on
    /// B.Cu, while its pads' outlines, on F.Cu and B.Cu alike, and the
    /// presence KiCad answers are byte for byte those from before the flip
    /// (`issue_261_flip.README.md`).
    static FLIP_261_AFTER: Capture = Capture {
        footprints: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_261_flip_footprints_after.ipc.bin"
        ),
        outlines: &[
            (
                BoardLayer::BlFCu,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_261_flip_polygons_before_F_Cu.ipc.bin"
                ),
            ),
            (
                BoardLayer::BlBCu,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_261_flip_polygons_before_F_Cu.ipc.bin"
                ),
            ),
        ],
        ..FLIP_261
    };

    // The four-layer board's NET_C copper on F.Cu, as KiCad names it.
    const VIA_F_TO_IN1_CU: &str = "ab6f8834-1aac-4fb7-b536-bb2b9e1d69cf";
    const F_CU_ARC: &str = "37d64abc-9509-4951-b192-03a717da9b67";
    const F_CU_TRACK: &str = "2b77c1c4-22b4-48fe-bffd-db391fd65958";

    fn recorded(type_name: &str, bytes: &[u8]) -> prost_types::Any {
        prost_types::Any {
            type_url: format!("type.googleapis.com/{type_name}"),
            value: bytes.to_vec(),
        }
    }

    /// [`replay_from`] the #96 repro board.
    fn replay(command: &prost_types::Any) -> Option<prost_types::Any> {
        replay_from(&ISSUE_96, command)
    }

    /// KiCad's recorded answer to the commands the check sends, cut down to
    /// the items and layers asked for, as KiCad answers. Footprints come from
    /// the store, so an applied move is read back.
    fn replay_from(capture: &Capture, command: &prost_types::Any) -> Option<prost_types::Any> {
        match any_type_name(command) {
            "kiapi.common.commands.GetItems" => {
                let request =
                    kiapi::common::commands::GetItems::decode(command.value.as_slice()).unwrap();
                let bytes = match request.types.as_slice() {
                    [kind] if *kind == Kot::KotPcbTrace as i32 => capture.tracks,
                    [kind] if *kind == Kot::KotPcbVia as i32 => capture.vias,
                    [kind] if *kind == Kot::KotPcbArc as i32 => capture.arcs,
                    _ => return None,
                };
                Some(recorded("kiapi.common.commands.GetItemsResponse", bytes))
            }
            "kiapi.board.commands.GetBoardEnabledLayers" => Some(recorded(
                "kiapi.board.commands.BoardEnabledLayersResponse",
                capture.enabled_layers,
            )),
            "kiapi.board.commands.CheckPadstackPresenceOnLayers" => {
                let request =
                    board_commands::CheckPadstackPresenceOnLayers::decode(command.value.as_slice())
                        .unwrap();
                let mut answer =
                    board_commands::PadstackPresenceResponse::decode(capture.presence).unwrap();
                answer.entries.retain(|entry| {
                    request.items.contains(entry.item.as_ref().unwrap())
                        && request.layers.contains(&entry.layer)
                });
                Some(pack_any(
                    &answer,
                    "kiapi.board.commands.PadstackPresenceResponse",
                ))
            }
            "kiapi.board.commands.GetPadShapeAsPolygon" => {
                let request =
                    board_commands::GetPadShapeAsPolygon::decode(command.value.as_slice()).unwrap();
                let &(_, bytes) = capture
                    .outlines
                    .iter()
                    .find(|(layer, _)| *layer as i32 == request.layer)?;
                let all = board_commands::PadShapeAsPolygonResponse::decode(bytes).unwrap();
                let mut answer = board_commands::PadShapeAsPolygonResponse::default();
                for pad in &request.pads {
                    if let Some(index) = all.pads.iter().position(|id| id == pad) {
                        answer.pads.push(all.pads[index].clone());
                        answer.polygons.push(all.polygons[index].clone());
                    }
                }
                Some(pack_any(
                    &answer,
                    "kiapi.board.commands.PadShapeAsPolygonResponse",
                ))
            }
            _ => None,
        }
    }

    struct Kicad {
        _dir: tempfile::TempDir,
        board: std::path::PathBuf,
        /// The board file as written, to prove it unchanged.
        board_text: &'static str,
        store: Arc<Mutex<ItemStore>>,
        sent: Arc<Mutex<Vec<String>>>,
        handler: McpHandler,
        _server: MockIpcServer,
    }

    /// A KiCad holding the repro board as recorded. `answer` stands in for
    /// it on the check's commands; [`replay`] is the faithful one.
    async fn kicad_with(
        answer: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
    ) -> Kicad {
        kicad_holding(&ISSUE_96, answer).await
    }

    /// A KiCad holding the four-layer board, replaying its recorded answers.
    async fn layers_kicad() -> Kicad {
        kicad_holding(&LAYERS, |command| replay_from(&LAYERS, command)).await
    }

    /// A KiCad holding the just-flipped board, replaying its recorded
    /// (stale-presence) answers.
    async fn flipped_kicad() -> Kicad {
        kicad_holding(&FLIPPED, |command| replay_from(&FLIPPED, command)).await
    }

    /// A KiCad holding `capture`'s board, its footprints in the store.
    async fn kicad_holding(
        capture: &Capture,
        answer: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
    ) -> Kicad {
        kicad_holding_store(capture, 0, move |command, _| answer(command)).await
    }

    /// As [`kicad_holding`], `answer` also given the store.
    async fn kicad_holding_store(
        capture: &Capture,
        busy_ends: usize,
        answer: impl Fn(&prost_types::Any, &mut ItemStore) -> Option<prost_types::Any> + Send + 'static,
    ) -> Kicad {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join(capture.board_name);
        std::fs::write(&board, capture.board).unwrap();
        let store = Arc::new(Mutex::new(ItemStore {
            items: kiapi::common::commands::GetItemsResponse::decode(capture.footprints)
                .unwrap()
                .items,
            ..Default::default()
        }));
        let sent = Arc::new(Mutex::new(Vec::new()));
        let log = sent.clone();
        let remaining = std::cell::Cell::new(busy_ends);
        let server = spawn_kicad_holding_board_with_reply_override(
            &board,
            vec![],
            move |command| {
                let name = command_name(command);
                if name != "GetOpenDocuments" {
                    log.lock().unwrap().push(name);
                }
                if command.type_url.ends_with("EndCommit") && remaining.get() > 0 {
                    remaining.set(remaining.get() - 1);
                    return Some(crate::tools::pcb_routing_items::tests::busy_reply());
                }
                None
            },
            item_responder(vec![], store.clone(), |_| {}, answer),
        );
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        Kicad {
            _dir: dir,
            board,
            board_text: capture.board,
            store,
            sent,
            handler,
            _server: server,
        }
    }

    async fn kicad() -> Kicad {
        kicad_with(replay).await
    }

    /// The command's short name, with what an `EndCommit` did to the commit:
    /// `EndCommit(drop)` or `EndCommit(commit)`.
    fn command_name(command: &prost_types::Any) -> String {
        let name = any_type_name(command).rsplit('.').next().unwrap();
        if name != "EndCommit" {
            return name.to_string();
        }
        let end = kiapi::common::commands::EndCommit::decode(command.value.as_slice()).unwrap();
        match kiapi::common::commands::CommitAction::try_from(end.action) {
            Ok(kiapi::common::commands::CommitAction::CmaDrop) => "EndCommit(drop)".to_string(),
            Ok(kiapi::common::commands::CommitAction::CmaCommit) => "EndCommit(commit)".to_string(),
            other => format!("EndCommit({other:?})"),
        }
    }

    impl Kicad {
        async fn call(&self, tool: &str, mut arguments: Value) -> (bool, Value) {
            arguments["board"] = json!(self.board.to_string_lossy());
            let response = self
                .handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 96,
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

        fn sent(&self, command: &str) -> bool {
            self.sent.lock().unwrap().iter().any(|sent| sent == command)
        }

        /// Asserts nothing that could change the board reached KiCad.
        fn assert_untouched(&self) {
            assert_eq!(
                self.store.lock().unwrap().updates,
                0,
                "UpdateItems reached KiCad"
            );
            assert!(!self.sent("UpdateItems") && !self.sent("BeginCommit"));
        }

        /// Asserts every command that reached KiCad only read the board.
        fn assert_only_reads(&self) {
            let sent = self.sent.lock().unwrap();
            assert!(!sent.is_empty());
            for command in sent.iter() {
                assert!(
                    matches!(
                        command.as_str(),
                        "GetItems"
                            | "SaveDocumentToString"
                            | "GetBoardEnabledLayers"
                            | "CheckPadstackPresenceOnLayers"
                            | "GetPadShapeAsPolygon"
                    ),
                    "{command} reached KiCad: {sent:?}"
                );
            }
        }

        /// The anchor and angle KiCad holds for `reference`, in nm and degrees.
        fn held(&self, reference: &str) -> (i64, i64, f64) {
            let store = self.store.lock().unwrap();
            let footprint = store
                .items
                .iter()
                .map(|item| {
                    kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap()
                })
                .find(|footprint| super::footprint_reference(footprint) == reference)
                .unwrap();
            let position = footprint.position.unwrap();
            (
                position.x_nm,
                position.y_nm,
                footprint
                    .orientation
                    .map_or(0.0, |angle| angle.value_degrees),
            )
        }
    }

    /// One expected conflict, written out from the board's geometry rather
    /// than read from the code under test.
    fn conflict(reference: &str, pad: &str, pad_net: &str, kind: &str, uuid: &str) -> Value {
        json!({
            "reference": reference,
            "pad": pad,
            "pad_net": pad_net,
            "layer": "F.Cu",
            "item_kind": kind,
            "item_uuid": uuid,
            "item_net": "NET_C",
        })
    }

    fn r1_to(x: f64, y: f64) -> Value {
        json!({ "placements": [{ "reference": "R1", "x": x, "y": y, "rotation": 0.0 }] })
    }

    fn assert_refused(body: &Value, operation: &str, expected: &[Value]) {
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
        assert_eq!(body["error"]["operation"], operation, "{body:#}");
        assert_eq!(body["copper_check"]["status"], "conflicts", "{body:#}");
        assert_eq!(
            body["copper_check"]["conflicts"],
            json!(expected),
            "{body:#}"
        );
        assert_eq!(
            body["error"]["reasons"].as_array().map(Vec::len),
            Some(expected.len()),
            "{body:#}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("Nothing was moved"),
            "{body:#}"
        );
    }

    /// Case 1: pad 1 (114.2 - 0.825 = 113.375, ±0.4) lies on the 0.25 mm
    /// track along y = 106; pad 2 (115.025 ± 0.4) covers both the track's end
    /// and the via at (115, 106). DRC catches this one.
    #[tokio::test]
    async fn case_1_on_the_tied_track_and_via_is_refused_before_any_update() {
        let kicad = kicad().await;
        let (is_error, body) = kicad
            .call("set_component_placements", r1_to(114.2, 106.0))
            .await;
        assert!(is_error, "{body:#}");
        assert_refused(
            &body,
            "set_component_placements",
            &[
                conflict("R1", "1", "NET_A", "track", TIED_TRACK),
                conflict("R1", "2", "NET_B", "via", TIED_VIA),
                conflict("R1", "2", "NET_B", "track", TIED_TRACK),
            ],
        );
        kicad.assert_untouched();
        assert_eq!(kicad.held("R1"), (110_000_000, 95_000_000, 0.0));
    }

    /// Case 2: pad 1 lands at (120, 100) on the lone via, the case DRC cannot
    /// see. KiCad reports the pads' outlines on B.Cu too, where the via also
    /// is, but the pads have no copper there, so nothing is reported on B.Cu.
    #[tokio::test]
    async fn case_2_on_the_lone_via_is_refused_on_f_cu_only() {
        let kicad = kicad().await;
        let (is_error, body) = kicad
            .call("set_component_placements", r1_to(120.825, 100.0))
            .await;
        assert!(is_error, "{body:#}");
        assert_refused(
            &body,
            "set_component_placements",
            &[conflict("R1", "1", "NET_A", "via", LONE_VIA)],
        );
        assert_eq!(body["copper_check"]["coverage"]["layers"], json!(["F.Cu"]));
        assert_eq!(body["copper_check"]["coverage"]["pad_count"], 2);
        kicad.assert_untouched();
    }

    /// Case 3: both pads (125 ± 0.4 and 126.65 ± 0.4) lie on the stub from
    /// x = 125 to 128.
    #[tokio::test]
    async fn case_3_on_the_stub_is_refused() {
        let kicad = kicad().await;
        let (is_error, body) = kicad
            .call("set_component_placements", r1_to(125.825, 100.0))
            .await;
        assert!(is_error, "{body:#}");
        assert_refused(
            &body,
            "set_component_placements",
            &[
                conflict("R1", "1", "NET_A", "track", STUB),
                conflict("R1", "2", "NET_B", "track", STUB),
            ],
        );
        kicad.assert_untouched();
    }

    /// Case 3 with the stub among the items a caller's commit removes: the
    /// check leaves it out and tests the rest of the board as before.
    #[tokio::test]
    async fn copper_the_same_commit_removes_is_left_out() {
        let kicad = kicad().await;
        let check = |ignored: &[&str]| {
            let address = kicad._server.address().to_string();
            let document =
                crate::tools::pcb_board::board_mock::board_document(&kicad.board.to_string_lossy());
            let ignored: std::collections::HashSet<String> =
                ignored.iter().map(|id| id.to_string()).collect();
            tokio::task::spawn_blocking(move || {
                let request =
                    super::PoseRequest::Set(copperpour_ipc::types::IpcFootprintPlacement {
                        reference: "R1".to_string(),
                        x: 125.825,
                        y: 100.0,
                        rotation: 0.0,
                    });
                let client = copperpour_ipc::client::KiCadIpcClient::new(address);
                super::check_live(
                    &client,
                    document,
                    &[request],
                    &ignored,
                    super::FootprintLocks::Include,
                )
                .unwrap()
            })
        };
        let all = check(&[]).await.unwrap();
        assert_eq!(all.conflicts.len(), 2, "{:#}", all.report());
        let rest = check(&[STUB]).await.unwrap();
        assert_eq!(rest.report()["status"], "clear", "{:#}", rest.report());
        assert_eq!(rest.track_count, all.track_count - 1);
        assert_eq!(rest.via_count, all.via_count);
        kicad.assert_untouched();
    }

    #[tokio::test]
    async fn a_dry_run_reports_the_conflicts_and_poses_and_moves_nothing() {
        let kicad = kicad().await;
        let mut arguments = r1_to(120.825, 100.0);
        arguments["dry_run"] = json!(true);
        let (is_error, body) = kicad.call("set_component_placements", arguments).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["dry_run"], true);
        assert_eq!(body["source"], "ipc");
        assert_eq!(
            body["copper_check"]["conflicts"],
            json!([conflict("R1", "1", "NET_A", "via", LONE_VIA)])
        );
        assert_eq!(
            body["placements"],
            json!([{
                "reference": "R1",
                "current": { "x": 110.0, "y": 95.0, "rotation": 0.0 },
                "target": { "x": 120.825, "y": 100.0, "rotation": 0.0 },
            }])
        );
        kicad.assert_untouched();
    }

    /// KiCad before 10.0.7 resets the teardrop settings of every pad of a
    /// footprint it is sent; the dry run names them (#2149).
    #[tokio::test]
    async fn a_dry_run_names_the_pad_teardrop_settings_a_move_resets() {
        let kicad = kicad_with(|command| {
            if command_name(command) != "SaveDocumentToString" {
                return replay(command);
            }
            let request =
                kiapi::common::commands::SaveDocumentToString::decode(command.value.as_slice());
            let footprint = |id| format!("(footprint (uuid \"{id}\") (pad \"2\" (teardrops)))");
            let r1 = footprint("10037c7b-af43-4fde-a3cd-11a43a5c9055");
            let r2 = footprint("a23adadf-1dd1-491b-9f4b-997b6570350a").replace("\"2\"", "\"1\"");
            Some(pack_any(
                &kiapi::common::commands::SavedDocumentResponse {
                    document: request.unwrap().document,
                    contents: format!("(kicad_pcb {r1} {r2})"),
                },
                "kiapi.common.commands.SavedDocumentResponse",
            ))
        })
        .await;
        for item in &mut kicad.store.lock().unwrap().items {
            use kiapi::board::types::{FootprintInstance, Pad};
            let mut footprint = FootprintInstance::decode(item.value.as_slice()).unwrap();
            for child in &mut footprint.definition.as_mut().unwrap().items {
                if copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad") {
                    let mut pad = Pad::decode(child.value.as_slice()).unwrap();
                    pad.teardrop = None;
                    child.value = pad.encode_to_vec();
                }
            }
            item.value = footprint.encode_to_vec();
        }
        let mut arguments = r1_to(120.825, 100.0);
        arguments["dry_run"] = json!(true);
        let (is_error, body) = kicad.call("set_component_placements", arguments).await;
        assert!(!is_error, "{body:#}");
        let named = body["not_carried"].to_string();
        assert!(named.contains("pad(s) R1 (2):"), "{body:#}");
        // The refused move resets nothing.
        let refused = r1_to(120.825, 100.0);
        let (is_error, body) = kicad.call("set_component_placements", refused).await;
        assert!(is_error && body.get("not_carried").is_none(), "{body:#}");
        // Of two footprints named R1, only the first moves.
        for item in &mut kicad.store.lock().unwrap().items {
            let mut footprint =
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap();
            if super::footprint_reference(&footprint) == "R2" {
                let field = footprint.reference_field.as_mut().unwrap();
                let text = field.text.as_mut().unwrap().text.as_mut().unwrap();
                text.text = "R1".to_string();
                item.value = footprint.encode_to_vec();
            }
        }
        let mv = json!({"reference": "R1", "x": 120.825, "y": 100.0, "dry_run": true});
        let (is_error, body) = kicad.call("move_component", mv).await;
        assert!(!is_error, "{body:#}");
        let named = body["not_carried"].to_string();
        assert!(named.contains("pad(s) R1 (2):"), "{body:#}");
        kicad.assert_untouched();
    }

    #[tokio::test]
    async fn allowed_conflicts_are_applied_and_still_reported() {
        let kicad = kicad().await;
        let mut arguments = r1_to(120.825, 100.0);
        arguments["allow_copper_conflicts"] = json!(true);
        let (is_error, body) = kicad.call("set_component_placements", arguments).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(kicad.store.lock().unwrap().updates, 1);
        assert_eq!(kicad.held("R1"), (120_825_000, 100_000_000, 0.0));
        assert_eq!(body["placements"][0]["x"], 120.825, "read back: {body:#}");
        assert_eq!(body["copper_check"]["status"], "conflicts");
        assert_eq!(
            body["copper_check"]["conflicts"],
            json!([conflict("R1", "1", "NET_A", "via", LONE_VIA)])
        );
        assert!(
            body["warning"]
                .as_str()
                .unwrap()
                .contains("allow_copper_conflicts")
        );
    }

    #[tokio::test]
    async fn a_clear_move_applies_with_an_empty_list() {
        let kicad = kicad().await;
        let (is_error, body) = kicad
            .call("set_component_placements", r1_to(110.0, 90.0))
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(kicad.held("R1"), (110_000_000, 90_000_000, 0.0));
        assert_eq!(body["copper_check"]["status"], "clear");
        assert_eq!(body["copper_check"]["conflicts"], json!([]));
        assert_eq!(
            body["copper_check"]["coverage"],
            json!({
                "pad_count": 2,
                "layers": ["F.Cu"],
                "via_count": 2,
                "track_count": 3,
                "arc_count": 0,
            })
        );
        assert!(body.get("warning").is_none(), "{body:#}");
    }

    /// R2's pad 1 is NET_C and sits on the NET_C track it is routed to; a
    /// small move keeps it there and pad 2 (NET_D) clear. Overlap with
    /// copper of the pad's own net is not a conflict.
    #[tokio::test]
    async fn copper_of_the_pads_own_net_is_not_a_conflict() {
        let kicad = kicad().await;
        let (is_error, body) = kicad
            .call(
                "set_component_placements",
                json!({ "placements": [{ "reference": "R2", "x": 100.0, "y": 109.9, "rotation": 0.0 }] }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["copper_check"]["status"], "clear", "{body:#}");
        assert_eq!(kicad.held("R2"), (100_000_000, 109_900_000, 0.0));
    }

    #[tokio::test]
    async fn move_component_refuses_the_same_way() {
        let kicad = kicad().await;
        let (is_error, body) = kicad
            .call(
                "move_component",
                json!({ "reference": "R1", "x": 120.825, "y": 100.0 }),
            )
            .await;
        assert!(is_error, "{body:#}");
        assert_refused(
            &body,
            "move_component",
            &[conflict("R1", "1", "NET_A", "via", LONE_VIA)],
        );
        kicad.assert_untouched();
    }

    /// Turning R2 half round about (100, 110) puts pad 2 (NET_D) where pad 1
    /// was, on the end of pad 1's NET_C track.
    #[tokio::test]
    async fn rotate_component_refuses_the_same_way() {
        let kicad = kicad().await;
        let (is_error, body) = kicad
            .call(
                "rotate_component",
                json!({ "reference": "R2", "rotation": 180.0 }),
            )
            .await;
        assert!(is_error, "{body:#}");
        assert_refused(
            &body,
            "rotate_component",
            &[conflict("R2", "2", "NET_D", "track", R2_TRACK)],
        );
        kicad.assert_untouched();
    }

    /// Aligning R1 (110, 95) and R2 (100, 110) to y = 106 puts R1's pads at
    /// 109.175 and 110.825, and R2's NET_D pad 2 at 100.825, on the tied
    /// track along y = 106, clear of its via at x = 115 (#261). R2's NET_C
    /// pad 1 lands on its own net's copper.
    #[tokio::test]
    async fn align_components_refuses_the_same_way() {
        let kicad = kicad().await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&kicad.handler);
        let (is_error, body) = kicad
            .call(
                "align_components",
                json!({ "references": ["R1", "R2"], "axis": "y", "value": 106.0 }),
            )
            .await;
        assert!(is_error, "{body:#}");
        assert_refused(
            &body,
            "align_components",
            &[
                conflict("R1", "1", "NET_A", "track", TIED_TRACK),
                conflict("R1", "2", "NET_B", "track", TIED_TRACK),
                conflict("R2", "2", "NET_D", "track", TIED_TRACK),
            ],
        );
        assert!(reporter.captured().is_empty(), "{body:#}");
        kicad.assert_untouched();
        assert_eq!(kicad.held("R1"), (110_000_000, 95_000_000, 0.0));
        assert_eq!(kicad.held("R2"), (100_000_000, 110_000_000, 0.0));
    }

    /// Aligning R2 (100, 110) to x = 98.35 puts pad 2 (NET_D) on the end of
    /// pad 1's NET_C track at (99.175, 110): a dry run reports it and the
    /// held and target poses, and moves nothing. R1 to y = 106 applies with
    /// its conflicts allowed.
    #[tokio::test]
    async fn align_components_dry_runs_and_applies_allowed_conflicts() {
        let kicad = kicad().await;
        let (is_error, body) = kicad
            .call(
                "align_components",
                json!({ "references": ["R2"], "axis": "x", "value": 98.35, "dry_run": true }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["dry_run"], true, "{body:#}");
        assert_eq!(
            body["copper_check"]["conflicts"],
            json!([conflict("R2", "2", "NET_D", "track", R2_TRACK)]),
            "{body:#}"
        );
        assert_eq!(
            body["placements"],
            json!([{
                "reference": "R2",
                "current": { "x": 100.0, "y": 110.0, "rotation": 0.0 },
                "target": { "x": 98.35, "y": 110.0, "rotation": 0.0 },
            }]),
            "{body:#}"
        );
        kicad.assert_untouched();

        let (is_error, body) = kicad
            .call(
                "align_components",
                json!({
                    "references": ["R1"], "axis": "y", "value": 106.0,
                    "allow_copper_conflicts": true,
                }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(kicad.held("R1"), (110_000_000, 106_000_000, 0.0));
        assert_eq!(body["aligned_count"], 1, "{body:#}");
        assert_eq!(body["copper_check"]["conflict_count"], 2, "{body:#}");
        assert!(
            body["warning"]
                .as_str()
                .unwrap()
                .contains("allow_copper_conflicts"),
            "{body:#}"
        );
    }

    #[tokio::test]
    async fn move_and_rotate_report_a_clear_check_when_they_apply() {
        let kicad = kicad().await;
        // The replay holds only the original outlines, so rotate a different footprint.
        let (is_error, body) = kicad
            .call(
                "move_component",
                json!({ "reference": "R2", "x": 110.0, "y": 90.0 }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["copper_check"]["status"], "clear", "{body:#}");
        assert_eq!(kicad.held("R2"), (110_000_000, 90_000_000, 0.0));
        let (is_error, body) = kicad
            .call(
                "rotate_component",
                json!({ "reference": "R1", "rotation": 90.0 }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["copper_check"]["status"], "clear", "{body:#}");
        assert_eq!(kicad.store.lock().unwrap().updates, 2);
        assert_eq!(kicad.held("R1"), (110_000_000, 95_000_000, 90.0));
    }

    /// A pad KiCad gives no outline for cannot be checked, so the move is
    /// refused, never applied on a check that did not run. The refusal is
    /// Copperpour's, decided before any commit, and no argument is at fault:
    /// `plan_blocked`, naming the tool (#240).
    #[tokio::test]
    async fn a_check_that_cannot_complete_moves_nothing() {
        let reason = format!(
            "the copper check could not complete, so nothing was moved: KiCad returned no \
             copper outline for pad {} on F.Cu",
            first_pad_kiid(FOOTPRINTS, "R1")
        );
        let mut placement = r1_to(110.0, 90.0);
        placement["allow_copper_conflicts"] = json!(true);
        for (tool, what, arguments) in [
            (
                "set_component_placements",
                "component placement batch",
                placement,
            ),
            (
                "move_component",
                "move",
                json!({ "reference": "R1", "x": 110.0, "y": 90.0 }),
            ),
            (
                "rotate_component",
                "rotation",
                json!({ "reference": "R1", "rotation": 90.0 }),
            ),
            (
                "align_components",
                "alignment",
                json!({ "references": ["R1"], "axis": "y", "value": 90.0 }),
            ),
            (
                "flip_component",
                "footprint flip",
                json!({ "reference": "R1", "layer": "B.Cu" }),
            ),
        ] {
            let kicad = kicad_with(|command| {
                if any_type_name(command) == "kiapi.board.commands.GetPadShapeAsPolygon" {
                    return Some(pack_any(
                        &board_commands::PadShapeAsPolygonResponse::default(),
                        "kiapi.board.commands.PadShapeAsPolygonResponse",
                    ));
                }
                replay(command)
            })
            .await;
            let reporter = crate::test_support::RecordingCaptureSink::install(&kicad.handler);
            let (is_error, body) = kicad.call(tool, arguments).await;
            assert!(is_error, "{tool}: {body:#}");
            assert!(reporter.captured().is_empty(), "{tool}: {body:#}");
            // A flip's own refusals have always named the operation so.
            let operation = if tool == "flip_component" { what } else { tool };
            kicad.assert_own_refusal(
                &body,
                what,
                &reason,
                json!({ "kind": "plan_blocked", "operation": operation, "reasons": [reason] }),
                &[],
            );
            kicad.assert_only_reads();
        }
    }

    /// Replace just one GetItems envelope, leaving all earlier reads intact.
    async fn check_inventory_refusal(
        capture: &'static Capture,
        kind: Kot,
        reply: kiapi::common::ApiResponse,
        tool: &str,
        mut arguments: Value,
        diagnostic: &str,
    ) -> Value {
        use crate::test_support::{RecordingCaptureSink, result_json, served_call};
        use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board_with_reply_override;
        use kiapi::common::commands::GetItems;

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join(capture.board_name);
        std::fs::write(&board, capture.board).unwrap();
        let sent = Arc::new(Mutex::new(Vec::new()));
        let log = sent.clone();
        let server = spawn_kicad_holding_board_with_reply_override(
            &board,
            vec![],
            move |command| {
                let name = command_name(command);
                if name == "GetOpenDocuments" {
                    return None;
                }
                if name == "GetItems"
                    && GetItems::decode(command.value.as_slice()).unwrap().types == [kind as i32]
                {
                    log.lock().unwrap().push("fault".into());
                    return Some(reply.clone());
                }
                log.lock().unwrap().push(name);
                None
            },
            move |command| {
                replay_from(capture, command).or_else(|| {
                    (command_name(command) == "GetItems").then(|| {
                        recorded("kiapi.common.commands.GetItemsResponse", capture.footprints)
                    })
                })
            },
        );
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let reporter = RecordingCaptureSink::install(&handler);
        arguments["board"] = json!(board);
        let result = served_call(&handler, tool, arguments).await;
        let body = result_json(&result);
        assert!(result.is_error, "{kind:?}: {body:#}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
        assert_eq!(body["error"]["operation"], tool);
        let reason = body["error"]["reasons"][0].as_str().unwrap();
        assert!(reason.contains(diagnostic), "{kind:?}: {body:#}");
        assert!(body["message"].as_str().unwrap().contains(reason));
        assert!(reporter.captured().is_empty(), "{body:#}");
        let sent = sent.lock().unwrap();
        assert_eq!(sent.last().unwrap(), "fault", "{sent:?}");
        if kind == Kot::KotPcbVia {
            assert_eq!(
                *sent,
                [
                    "SaveDocumentToString",
                    "GetItems",
                    "GetBoardEnabledLayers",
                    "fault"
                ]
            );
        }
        assert!(
            sent.iter().all(|command| matches!(
                command.as_str(),
                "SaveDocumentToString" | "GetItems" | "GetBoardEnabledLayers" | "fault"
            )),
            "{sent:?}"
        );
        assert_eq!(std::fs::read_to_string(&board).unwrap(), capture.board);
        body
    }

    #[tokio::test]
    async fn a_kicad_status_in_the_copper_check_preserves_the_plan_block() {
        use Kot::{KotPcbFootprint, KotPcbVia};
        use kiapi::common::ApiStatusCode::{AsBadRequest, AsBusy, AsNotReady};
        use kiapi::common::{ApiResponse, ApiResponseStatus};
        let rejected = (AsBadRequest, "AS_BAD_REQUEST", "preflight_refusal", false);
        let busy = (AsBusy, "AS_BUSY", "kicad_api_rejection", true);
        let starting = (AsNotReady, "AS_NOT_READY", "kicad_not_ready", true);
        for (kind, (status, expected, cause, retry)) in [
            (KotPcbVia, rejected),
            (KotPcbFootprint, rejected),
            (KotPcbFootprint, busy),
            (KotPcbFootprint, starting),
        ] {
            let body = check_inventory_refusal(
                &ISSUE_96,
                kind,
                ApiResponse {
                    status: Some(ApiResponseStatus {
                        status: status as i32,
                        error_message: "inventory refused".into(),
                    }),
                    ..Default::default()
                },
                "move_component",
                json!({ "reference": "R1", "x": 110.0, "y": 90.0 }),
                "inventory refused",
            )
            .await;
            let recovery = &body["recovery"];
            assert_eq!(recovery["evidence"]["status"], expected);
            assert_eq!(recovery["cause"], cause);
            assert_eq!(recovery["mutation_outcome"], "none");
            assert_eq!(recovery["retry_safe"], retry);
            if retry {
                assert!(
                    recovery["evidence"]["message"]
                        .as_str()
                        .unwrap()
                        .contains("inventory refused")
                );
            }
        }
    }

    fn ok_reply(message: Option<prost_types::Any>) -> kiapi::common::ApiResponse {
        use kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode};
        ApiResponse {
            status: Some(ApiResponseStatus {
                status: ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            message,
            header: None,
        }
    }

    #[tokio::test]
    async fn an_incomplete_inventory_blocks_even_a_preview_or_override() {
        const RESPONSE: &str = "kiapi.common.commands.GetItemsResponse";
        // ARCS is a recorded, valid empty inventory. The same bytes in
        // another response type are not evidence of an empty inventory.
        for (capture, kind, x, y) in [
            (&ISSUE_96, Kot::KotPcbFootprint, 120.825, 100.0),
            (&ISSUE_96, Kot::KotPcbVia, 120.825, 100.0),
            (&ISSUE_96, Kot::KotPcbTrace, 125.825, 100.0),
            (&LAYERS, Kot::KotPcbArc, 155.825, 90.0),
        ] {
            let mut preview = r1_to(x, y);
            preview["dry_run"] = json!(true);
            let mut allowed = r1_to(x, y);
            allowed["allow_copper_conflicts"] = json!(true);
            let unrelated = recorded("kiapi.common.commands.GetOpenDocumentsResponse", ARCS);
            for (arguments, message, cause) in [
                (r1_to(x, y), None, "no GetItems response payload"),
                (
                    allowed,
                    Some(unrelated),
                    "unexpected GetItems response type",
                ),
                (
                    preview,
                    Some(recorded(RESPONSE, &[0xff])),
                    "Failed to decode protobuf Any body",
                ),
            ] {
                check_inventory_refusal(
                    capture,
                    kind,
                    ok_reply(message),
                    "set_component_placements",
                    arguments,
                    cause,
                )
                .await;
            }
        }
    }

    #[tokio::test]
    async fn invalid_inventory_items_block_the_check_before_target_resolution() {
        use kiapi::common::commands::GetItemsResponse;
        let reply = GetItemsResponse::decode(FOOTPRINTS).unwrap();
        let mut unreadable = reply.items[0].clone();
        unreadable.value = vec![0xff];
        let mut no_id = unreadable.clone();
        no_id.value.clear();
        for (item, cause) in [
            (unreadable, "Failed to decode protobuf Any body"),
            (no_id, "has no readable KIID"),
            (reply.items[0].clone(), "duplicate KIID"),
            (
                GetItemsResponse::decode(VIAS).unwrap().items.remove(0),
                "unexpected inventory item type",
            ),
        ] {
            let mut invalid = reply.clone();
            invalid.items.push(item);
            let message = pack_any(&invalid, "kiapi.common.commands.GetItemsResponse");
            check_inventory_refusal(
                &ISSUE_96,
                Kot::KotPcbFootprint,
                ok_reply(Some(message)),
                "set_component_placements",
                r1_to(110.0, 90.0),
                cause,
            )
            .await;
        }
    }

    /// With no live KiCad the file is still edited, but the check is reported
    /// as not run, never as clear; a dry run there writes nothing.
    #[tokio::test]
    async fn the_closed_file_path_reports_the_check_as_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("issue_96.kicad_pcb");
        std::fs::write(&board, BOARD).unwrap();
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: String::new(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let call = |tool: &'static str, mut arguments: Value| {
            arguments["board"] = json!(board.to_string_lossy());
            let handler = &handler;
            async move {
                let response = handler
                    .handle_message(json!({
                        "jsonrpc": "2.0",
                        "id": 96,
                        "method": "tools/call",
                        "params": { "name": tool, "arguments": arguments }
                    }))
                    .await
                    .unwrap();
                let result = response.result.unwrap();
                let body: Value =
                    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
                (result["isError"] == json!(true), body)
            }
        };
        let not_run = |body: &Value| {
            assert_eq!(body["source"], "file", "{body:#}");
            assert_eq!(body["copper_check"]["status"], "not_run", "{body:#}");
            assert_eq!(body["copper_check"]["reason"], "no_live_board", "{body:#}");
            assert!(body["copper_check"].get("conflicts").is_none(), "{body:#}");
        };

        let mut dry_run = r1_to(120.825, 100.0);
        dry_run["dry_run"] = json!(true);
        let (is_error, body) = call("set_component_placements", dry_run).await;
        assert!(!is_error, "{body:#}");
        not_run(&body);
        assert_eq!(body["dry_run"], true);
        assert_eq!(
            body["placements"],
            json!([{
                "reference": "R1",
                "current": { "x": 110.0, "y": 95.0, "rotation": 0.0 },
                "target": { "x": 120.825, "y": 100.0, "rotation": 0.0 },
            }])
        );
        for (tool, arguments, target) in [
            (
                "move_component",
                json!({ "reference": "R1", "x": 120.825, "y": 100.0, "dry_run": true }),
                json!({ "x": 120.825, "y": 100.0, "rotation": 0.0 }),
            ),
            (
                "rotate_component",
                json!({ "reference": "R1", "rotation": 90.0, "dry_run": true }),
                json!({ "x": 110.0, "y": 95.0, "rotation": 90.0 }),
            ),
        ] {
            let (is_error, body) = call(tool, arguments).await;
            assert!(!is_error, "{tool}: {body:#}");
            not_run(&body);
            assert_eq!(body["placements"][0]["target"], target, "{tool}: {body:#}");
        }
        let (is_error, body) = call(
            "flip_component",
            json!({ "reference": "R1", "layer": "B.Cu", "dry_run": true }),
        )
        .await;
        assert!(!is_error, "{body:#}");
        not_run(&body);
        assert_eq!(
            (&body["dry_run"], &body["changed"]),
            (&json!(true), &json!(true))
        );
        // A flip the file path refuses is refused the same way in a dry run.
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
        let missing = json!({ "reference": "R404", "layer": "B.Cu" });
        let mut missing_dry_run = missing.clone();
        missing_dry_run["dry_run"] = json!(true);
        let (is_error, refused) = call("flip_component", missing_dry_run).await;
        assert!(is_error, "{refused:#}");
        assert_eq!(refused, call("flip_component", missing).await.1);
        assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused:#}");
        assert_eq!(refused["error"]["field"], "reference", "{refused:#}");
        assert!(
            refused["message"].as_str().unwrap().contains("R404"),
            "{refused:#}"
        );
        assert!(reporter.captured().is_empty(), "{refused:#}");

        assert_eq!(
            std::fs::read_to_string(&board).unwrap(),
            BOARD,
            "a dry run writes nothing"
        );

        let (is_error, body) = call(
            "move_component",
            json!({ "reference": "R1", "x": 120.825, "y": 100.0 }),
        )
        .await;
        assert!(!is_error, "{body:#}");
        not_run(&body);
        let saved = std::fs::read_to_string(&board).unwrap();
        assert!(saved.contains("(at 120.825 100)"), "the move was written");

        for (tool, arguments) in [
            (
                "rotate_component",
                json!({ "reference": "R1", "rotation": 90.0 }),
            ),
            ("set_component_placements", r1_to(110.0, 95.0)),
            (
                "flip_component",
                json!({ "reference": "R1", "layer": "B.Cu" }),
            ),
        ] {
            let (is_error, body) = call(tool, arguments).await;
            assert!(!is_error, "{tool}: {body:#}");
            not_run(&body);
        }
        assert!(
            std::fs::read_to_string(&board)
                .unwrap()
                .contains("(layer \"B.Cu\")\n\t\t(uuid \"10037c7b-af43-4fde-a3cd-11a43a5c9055\")")
        );
    }

    /// A dry run moving R1 to `(x, 90)` on the four-layer board, which puts
    /// pad 1 at `(x - 0.825, 90)` on the NET_C copper of one spot. Its pads
    /// have copper on F.Cu only, so they are tested there alone, and only
    /// reads reach KiCad. Returns `copper_check`.
    async fn r1_dry_run_on_the_four_layer_board(x: f64) -> Value {
        let kicad = layers_kicad().await;
        let mut arguments = r1_to(x, 90.0);
        arguments["dry_run"] = json!(true);
        let (is_error, body) = kicad.call("set_component_placements", arguments).await;
        assert!(!is_error, "{body:#}");
        let placement = &body["placements"][0];
        assert_eq!(body["count"], 1, "{body:#}");
        assert_eq!(placement["reference"], "R1", "{body:#}");
        assert_eq!(
            placement["current"],
            json!({ "x": 110.0, "y": 95.0, "rotation": 0.0 }),
            "{body:#}"
        );
        // To the nanometre: `mm_to_nm` truncates, so 130.825 mm is planned,
        // and applied, at 130 824 999 nm.
        let target = &placement["target"];
        assert!(
            (target["x"].as_f64().unwrap() - x).abs() * 1e6 < 1.5,
            "{body:#}"
        );
        assert_eq!(target["y"], 90.0, "{body:#}");
        assert_eq!(target["rotation"], 0.0, "{body:#}");
        assert_eq!(
            body["copper_check"]["coverage"],
            json!({
                "pad_count": 2,
                "layers": ["F.Cu"],
                "via_count": 2,
                "track_count": 2,
                "arc_count": 2,
            }),
            "{body:#}"
        );
        kicad.assert_only_reads();
        kicad.assert_untouched();
        body["copper_check"].clone()
    }

    fn assert_clear(check: &Value) {
        assert_eq!(check["status"], "clear", "{check:#}");
        assert_eq!(check["conflicts"], json!([]), "{check:#}");
    }

    /// Spot A: both pads, at (130, 90) and (131.65, 90), lie over the NET_C
    /// track (128, 90)-(134, 90), which is on B.Cu.
    #[tokio::test]
    async fn a_pad_over_a_track_on_another_layer_is_clear() {
        assert_clear(&r1_dry_run_on_the_four_layer_board(130.825).await);
    }

    /// Spot B: pad 1 lands on the blind via at (140, 90), which spans In2.Cu
    /// to B.Cu. KiCad reports it not present on F.Cu.
    #[tokio::test]
    async fn a_pad_over_a_blind_via_absent_from_its_layer_is_clear() {
        assert_clear(&r1_dry_run_on_the_four_layer_board(140.825).await);
    }

    /// Spot C: pad 1 lands on the blind via at (146, 90), which spans F.Cu
    /// to In1.Cu.
    #[tokio::test]
    async fn a_pad_over_a_blind_via_on_its_layer_conflicts() {
        let check = r1_dry_run_on_the_four_layer_board(146.825).await;
        assert_eq!(check["status"], "conflicts", "{check:#}");
        assert_eq!(
            check["conflicts"],
            json!([conflict("R1", "1", "NET_A", "via", VIA_F_TO_IN1_CU)]),
            "{check:#}"
        );
    }

    /// Spot D: the F.Cu arc (153.5, 91)-(155, 90)-(156.5, 91) peaks at
    /// (155, 90), inside pad 1 (155 ± 0.4, 90 ± 0.475), while its chord
    /// along y = 91 passes 0.4 mm below the pad: only the curve reaches it.
    /// Pad 2 clears the arc by about 31 µm at its rounded corner.
    #[tokio::test]
    async fn a_pad_over_an_arc_on_its_layer_conflicts() {
        let check = r1_dry_run_on_the_four_layer_board(155.825).await;
        assert_eq!(check["status"], "conflicts", "{check:#}");
        assert_eq!(
            check["conflicts"],
            json!([conflict("R1", "1", "NET_A", "arc", F_CU_ARC)]),
            "{check:#}"
        );
    }

    /// Spot E: the same arc on B.Cu, at (163.5, 91)-(165, 90)-(166.5, 91).
    #[tokio::test]
    async fn a_pad_over_an_arc_on_another_layer_is_clear() {
        assert_clear(&r1_dry_run_on_the_four_layer_board(165.825).await);
    }

    /// Spot A applied: a move whose only copper is on another layer goes
    /// through.
    #[tokio::test]
    async fn a_clear_move_over_copper_on_another_layer_applies() {
        let kicad = layers_kicad().await;
        let (is_error, body) = kicad
            .call("set_component_placements", r1_to(130.825, 90.0))
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(kicad.store.lock().unwrap().updates, 1);
        let (x, y, rotation) = kicad.held("R1");
        assert!(
            (x - 130_825_000).abs() <= 1 && (y, rotation) == (90_000_000, 0.0),
            "R1 held at {:?}",
            (x, y, rotation)
        );
        assert_eq!(body["copper_check"]["status"], "clear", "{body:#}");
        assert_eq!(body["copper_check"]["conflicts"], json!([]), "{body:#}");
        assert!(body.get("warning").is_none(), "{body:#}");
    }

    /// Spot F: R3, held at 90°, moved to (175, 90) stays at 90°, so pad 2
    /// lands at (175 ± 0.475, 89.175 ± 0.4) on the NET_C track along
    /// y = 88.9 (± 0.125). At 0° both pads would clear it.
    #[tokio::test]
    async fn move_component_checks_the_rotation_kicad_holds() {
        let kicad = layers_kicad().await;
        let expected = [conflict("R3", "2", "NET_F", "track", F_CU_TRACK)];
        let (is_error, body) = kicad
            .call(
                "move_component",
                json!({ "reference": "R3", "x": 175.0, "y": 90.0, "dry_run": true }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(
            body["placements"],
            json!([{
                "reference": "R3",
                "current": { "x": 110.0, "y": 105.0, "rotation": 90.0 },
                "target": { "x": 175.0, "y": 90.0, "rotation": 90.0 },
            }]),
            "{body:#}"
        );
        assert_eq!(
            body["copper_check"]["conflicts"],
            json!(expected),
            "{body:#}"
        );

        let (is_error, body) = kicad
            .call(
                "move_component",
                json!({ "reference": "R3", "x": 175.0, "y": 90.0 }),
            )
            .await;
        assert!(is_error, "{body:#}");
        assert_refused(&body, "move_component", &expected);
        kicad.assert_untouched();
        assert_eq!(kicad.held("R3"), (110_000_000, 105_000_000, 90.0));
    }

    /// Two footprints are R4. A batch refuses a reference the board holds
    /// twice in the check, before any commit, as Copperpour's own refusal
    /// naming the placement's reference (#240). A single move or rotation
    /// takes the first, as `move_footprint` does, so only the batch refuses.
    #[tokio::test]
    async fn a_batch_naming_a_reference_held_twice_is_refused_as_copperpours_own() {
        let kicad = layers_kicad().await;
        let (is_error, body) = kicad
            .call(
                "set_component_placements",
                json!({
                    "placements": [
                        { "reference": "R1", "x": 110.0, "y": 95.0, "rotation": 0.0 },
                        { "reference": "R4", "x": 130.0, "y": 110.0, "rotation": 0.0 },
                    ],
                }),
            )
            .await;
        assert!(is_error, "{body:#}");
        let reason = "footprint reference 'R4' appears more than once on the board";
        kicad.assert_own_refusal(
            &body,
            "component placement batch",
            reason,
            invalid_argument("placements[1].reference", reason),
            &[],
        );
        kicad.assert_only_reads();
    }

    /// Two footprints are R4. A batch refuses a reference the board holds
    /// twice, and so does its dry run, rather than checking one of them.
    #[tokio::test]
    async fn a_dry_run_naming_a_reference_held_twice_is_refused() {
        let kicad = layers_kicad().await;
        let (is_error, body) = kicad
            .call(
                "set_component_placements",
                json!({
                    "placements": [{ "reference": "R4", "x": 130.0, "y": 110.0, "rotation": 0.0 }],
                    "dry_run": true,
                }),
            )
            .await;
        assert!(is_error, "{body:#}");
        assert!(
            body.to_string()
                .contains("footprint reference 'R4' appears more than once on the board"),
            "{body:#}"
        );
        kicad.assert_only_reads();
        kicad.assert_untouched();
    }

    // ─── Refusals Copperpour makes itself inside a live placement (#240) ────

    /// The #240 board (`issue_240_ipc.README.md`): Y1, the stock crystal with
    /// one added rounded rectangle on F.Fab; U1, the stock Honeywell_ABPDAN
    /// and its two textboxes; U2, the stock DIP-8 and its reference point,
    /// which moves with it since #270. No copper, so every check is clear.
    static ISSUE_240: Capture = Capture {
        board_name: "issue240.kicad_pcb",
        board: include_str!("../../../copperpour-core/tests/fixtures/issue_240.kicad_pcb"),
        footprints: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_240_footprints.ipc.bin"
        ),
        tracks: include_bytes!("../../../copperpour-core/tests/fixtures/issue_240_tracks.ipc.bin"),
        vias: include_bytes!("../../../copperpour-core/tests/fixtures/issue_240_vias.ipc.bin"),
        arcs: include_bytes!("../../../copperpour-core/tests/fixtures/issue_240_arcs.ipc.bin"),
        enabled_layers: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_240_enabled_layers.ipc.bin"
        ),
        presence: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_240_presence.ipc.bin"
        ),
        outlines: &[
            (
                BoardLayer::BlFCu,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_240_polygons_F_Cu.ipc.bin"
                ),
            ),
            (
                BoardLayer::BlBCu,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_240_polygons_B_Cu.ipc.bin"
                ),
            ),
        ],
    };

    async fn issue_240_kicad() -> Kicad {
        kicad_holding(&ISSUE_240, |command| replay_from(&ISSUE_240, command)).await
    }

    /// The #270 board (`issue_270_unknown_ipc.README.md`): J1, the stock
    /// 1×4 pin header with one added QR barcode, a type the transform does
    /// not carry. No copper, so every check is clear.
    static ISSUE_270_UNKNOWN: Capture = Capture {
        board_name: "issue270_unknown.kicad_pcb",
        board: include_str!("../../../copperpour-core/tests/fixtures/issue_270_unknown.kicad_pcb"),
        footprints: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_270_unknown_footprints.ipc.bin"
        ),
        tracks: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_270_unknown_tracks.ipc.bin"
        ),
        vias: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_270_unknown_vias.ipc.bin"
        ),
        arcs: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_270_unknown_arcs.ipc.bin"
        ),
        enabled_layers: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_270_unknown_enabled_layers.ipc.bin"
        ),
        presence: include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_270_unknown_presence.ipc.bin"
        ),
        outlines: &[
            (
                BoardLayer::BlFCu,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_270_unknown_polygons_F_Cu.ipc.bin"
                ),
            ),
            (
                BoardLayer::BlBCu,
                include_bytes!(
                    "../../../copperpour-core/tests/fixtures/issue_270_unknown_polygons_B_Cu.ipc.bin"
                ),
            ),
        ],
    };

    async fn issue_270_unknown_kicad() -> Kicad {
        kicad_holding(&ISSUE_270_UNKNOWN, |command| {
            replay_from(&ISSUE_270_UNKNOWN, command)
        })
        .await
    }

    // The refusals, written out rather than read from the code under test.
    const ROUNDED_RECTANGLE: &str = "cannot rotate footprint 'Y1' by a non-90° angle: its \
         rounded-rectangle graphic on F.Fab has no off-axis form; use a multiple of 90°";
    const TEXTBOX: &str = "cannot rotate footprint 'U1' by a non-90° angle: it contains a textbox; use a multiple \
         of 90°";
    const BARCODE: &str = "footprint 'J1' contains an item of unsupported type \
         'kiapi.board.types.Barcode'; refusing to move/rotate it via IPC to avoid detaching it";

    /// The commit commands of a write refused inside its commit: the commit
    /// is dropped, never pushed.
    const DROPPED: &[&str] = &["BeginCommit", "EndCommit(drop)"];

    fn invalid_argument(field: &str, reason: &str) -> Value {
        json!({ "kind": "invalid_argument", "field": field, "reason": reason })
    }

    fn unsupported(tool: &str) -> Value {
        json!({ "kind": "unsupported_capability", "capability": tool, "kicad_version": null })
    }

    /// The KIID of `reference`'s first pad in a recorded `GetItemsResponse`.
    fn first_pad_kiid(footprints: &[u8], reference: &str) -> String {
        kiapi::common::commands::GetItemsResponse::decode(footprints)
            .unwrap()
            .items
            .iter()
            .map(|item| {
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap()
            })
            .find(|footprint| super::footprint_reference(footprint) == reference)
            .unwrap()
            .definition
            .unwrap()
            .items
            .iter()
            .find(|item| any_type_name(item) == "kiapi.board.types.Pad")
            .map(|item| kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap())
            .and_then(|pad| pad.id)
            .unwrap()
            .value
    }

    impl Kicad {
        /// The commit commands KiCad received, in order.
        fn commits(&self) -> Vec<String> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .filter(|command| command.contains("Commit"))
                .cloned()
                .collect()
        }

        /// Asserts a refusal Copperpour made itself: worded as its own and
        /// never as KiCad's, with `error` exactly, the board file as written,
        /// no command that adds, changes or deletes an item, and `commits` as
        /// the commit commands KiCad received.
        fn assert_own_refusal(
            &self,
            body: &Value,
            what: &str,
            reason: &str,
            error: Value,
            commits: &[&str],
        ) {
            assert_eq!(
                body["message"],
                format!("The {what} was not written: {reason}. The board file was not modified."),
                "{body:#}"
            );
            let text = body.to_string();
            assert!(
                !text.contains("KiCAD rejected") && !text.contains("may hold this board open"),
                "{text}"
            );
            assert_eq!(body["error"], error, "{body:#}");
            assert_eq!(
                std::fs::read_to_string(&self.board).unwrap(),
                self.board_text
            );
            {
                let store = self.store.lock().unwrap();
                assert_eq!((store.creates, store.updates, store.deletes), (0, 0, 0));
            }
            for mutation in ["CreateItems", "UpdateItems", "DeleteItems"] {
                assert!(!self.sent(mutation), "{mutation} reached KiCad");
            }
            assert_eq!(self.commits(), commits, "{:?}", self.sent.lock().unwrap());
        }

        /// Where KiCad holds `reference`'s one reference point, in nm.
        fn held_point(&self, reference: &str) -> (i64, i64) {
            let store = self.store.lock().unwrap();
            let footprint = store
                .items
                .iter()
                .map(|item| {
                    kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap()
                })
                .find(|footprint| super::footprint_reference(footprint) == reference)
                .unwrap();
            let points: Vec<_> = footprint
                .definition
                .unwrap()
                .items
                .iter()
                .filter(|item| any_type_name(item) == "kiapi.board.types.ReferencePoint")
                .map(|item| {
                    kiapi::board::types::ReferencePoint::decode(item.value.as_slice()).unwrap()
                })
                .collect();
            assert_eq!(points.len(), 1, "{reference}: {points:?}");
            let position = points[0].position.unwrap();
            (position.x_nm, position.y_nm)
        }
    }

    /// #240's own case: a non-90° rotation of a footprint holding a rounded
    /// rectangle. `rotate_component` refuses it before any commit opens; the
    /// batch refuses it inside its commit, which it drops.
    #[tokio::test]
    async fn a_rounded_rectangle_refuses_an_off_axis_rotation_as_copperpours_own() {
        let kicad = issue_240_kicad().await;
        let (is_error, body) = kicad
            .call(
                "rotate_component",
                json!({ "reference": "Y1", "rotation": -45.0 }),
            )
            .await;
        assert!(is_error, "{body:#}");
        kicad.assert_own_refusal(
            &body,
            "rotation",
            ROUNDED_RECTANGLE,
            invalid_argument("rotation", ROUNDED_RECTANGLE),
            &[],
        );

        let kicad = issue_240_kicad().await;
        let (is_error, body) = kicad
            .call(
                "set_component_placements",
                json!({
                    "placements": [
                        { "reference": "U1", "x": 125.0, "y": 95.0, "rotation": 0.0 },
                        { "reference": "Y1", "x": 110.0, "y": 95.0, "rotation": -45.0 },
                    ],
                }),
            )
            .await;
        assert!(is_error, "{body:#}");
        kicad.assert_own_refusal(
            &body,
            "component placement batch",
            ROUNDED_RECTANGLE,
            invalid_argument("placements[1].rotation", ROUNDED_RECTANGLE),
            DROPPED,
        );
    }

    /// A textbox refuses an off-axis rotation the same way: before any
    /// commit for `rotate_component`, inside the batch's dropped commit.
    #[tokio::test]
    async fn a_textbox_refuses_an_off_axis_rotation_as_copperpours_own() {
        let kicad = issue_240_kicad().await;
        let (is_error, body) = kicad
            .call(
                "rotate_component",
                json!({ "reference": "U1", "rotation": 30.0 }),
            )
            .await;
        assert!(is_error, "{body:#}");
        kicad.assert_own_refusal(
            &body,
            "rotation",
            TEXTBOX,
            invalid_argument("rotation", TEXTBOX),
            &[],
        );

        let kicad = issue_240_kicad().await;
        let (is_error, body) = kicad
            .call(
                "set_component_placements",
                json!({ "placements": [{ "reference": "U1", "x": 125.0, "y": 95.0, "rotation": 30.0 }] }),
            )
            .await;
        assert!(is_error, "{body:#}");
        kicad.assert_own_refusal(
            &body,
            "component placement batch",
            TEXTBOX,
            invalid_argument("placements[0].rotation", TEXTBOX),
            DROPPED,
        );
    }

    /// An item Copperpour cannot carry along, here J1's barcode, refuses
    /// every move of its footprint, of any angle: `move_component` and `rotate_component`
    /// before any commit, the batch and `align_components` inside their
    /// commits, which they drop. The footprint is a valid argument, so the
    /// refusal is `unsupported_capability`, naming the tool.
    #[tokio::test]
    async fn an_unsupported_item_refuses_every_move_as_copperpours_own() {
        for (tool, what, arguments, commits) in [
            (
                "move_component",
                "move",
                json!({ "reference": "J1", "x": 115.0, "y": 95.0 }),
                &[][..],
            ),
            (
                "rotate_component",
                "rotation",
                json!({ "reference": "J1", "rotation": 90.0 }),
                &[][..],
            ),
            (
                "set_component_placements",
                "component placement batch",
                json!({ "placements": [{ "reference": "J1", "x": 115.0, "y": 95.0, "rotation": 0.0 }] }),
                DROPPED,
            ),
            (
                "align_components",
                "alignment",
                json!({ "references": ["J1"], "axis": "x", "value": 115.0 }),
                DROPPED,
            ),
        ] {
            let kicad = issue_270_unknown_kicad().await;
            let (is_error, body) = kicad.call(tool, arguments).await;
            assert!(is_error, "{tool}: {body:#}");
            kicad.assert_own_refusal(&body, what, BARCODE, unsupported(tool), commits);
        }
    }

    /// U2's reference point, which KiCad 10.0.8 sent (3.81, 3.81) mm from
    /// its anchor at (140, 95) mm, moves and turns with it in the
    /// `UpdateItems` each placement tool commits (#270). KiCad re-creates
    /// the point where that message says, so one left behind would detach
    /// from its package. The expected poses are worked out by hand: a
    /// rotation of 90° turns (+3.81, +3.81) about the anchor to
    /// (+3.81, −3.81), KiCad's counterclockwise with Y down.
    #[tokio::test]
    async fn a_reference_point_follows_its_footprint() {
        for (tool, arguments, anchor, point) in [
            (
                "move_component",
                json!({ "reference": "U2", "x": 145.0, "y": 95.0 }),
                (145_000_000, 95_000_000, 0.0),
                (148_810_000, 98_810_000),
            ),
            (
                "rotate_component",
                json!({ "reference": "U2", "rotation": 90.0 }),
                (140_000_000, 95_000_000, 90.0),
                (143_810_000, 91_190_000),
            ),
            (
                "set_component_placements",
                json!({ "placements": [{ "reference": "U2", "x": 145.0, "y": 95.0, "rotation": 90.0 }] }),
                (145_000_000, 95_000_000, 90.0),
                (148_810_000, 91_190_000),
            ),
            (
                "align_components",
                json!({ "references": ["U2"], "axis": "x", "value": 145.0 }),
                (145_000_000, 95_000_000, 0.0),
                (148_810_000, 98_810_000),
            ),
        ] {
            let kicad = issue_240_kicad().await;
            assert_eq!(kicad.held_point("U2"), (143_810_000, 98_810_000));
            let (is_error, body) = kicad.call(tool, arguments).await;
            assert!(!is_error, "{tool}: {body:#}");
            assert_eq!(kicad.held("U2"), anchor, "{tool}");
            assert_eq!(kicad.held_point("U2"), point, "{tool}");
            assert_eq!(kicad.store.lock().unwrap().updates, 1, "{tool}");
            assert!(!kicad.sent("EndCommit(drop)"), "{tool}");
        }
    }

    /// A reference no footprint carries: the placement tools refuse it in
    /// the check, before any commit, each naming its own argument.
    #[tokio::test]
    async fn a_missing_reference_is_refused_as_copperpours_own() {
        let in_check = "footprint R9 not found on board";
        for (tool, what, arguments, reason, field, commits) in [
            (
                "move_component",
                "move",
                json!({ "reference": "R9", "x": 110.0, "y": 90.0 }),
                in_check,
                "reference",
                &[][..],
            ),
            (
                "rotate_component",
                "rotation",
                json!({ "reference": "R9", "rotation": 90.0 }),
                in_check,
                "reference",
                &[][..],
            ),
            (
                "set_component_placements",
                "component placement batch",
                json!({
                    "placements": [
                        { "reference": "R1", "x": 110.0, "y": 95.0, "rotation": 0.0 },
                        { "reference": "R9", "x": 110.0, "y": 90.0, "rotation": 0.0 },
                    ],
                }),
                in_check,
                "placements[1].reference",
                &[][..],
            ),
            (
                "align_components",
                "alignment",
                json!({ "references": ["R9"], "axis": "x", "value": 110.0 }),
                in_check,
                "references[0]",
                &[][..],
            ),
        ] {
            let kicad = kicad().await;
            let reporter = crate::test_support::RecordingCaptureSink::install(&kicad.handler);
            let (is_error, body) = kicad.call(tool, arguments).await;
            assert!(is_error, "{tool}: {body:#}");
            assert!(reporter.captured().is_empty(), "{tool}: {body:#}");
            kicad.assert_own_refusal(
                &body,
                what,
                reason,
                invalid_argument(field, reason),
                commits,
            );
        }
    }

    /// An `UpdateItems` reply that gives its one item `code`.
    fn update_answer(code: kiapi::common::commands::ItemStatusCode) -> prost_types::Any {
        pack_any(
            &kiapi::common::commands::UpdateItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                updated_items: vec![kiapi::common::commands::ItemUpdateResult {
                    status: Some(kiapi::common::commands::ItemStatus {
                        code: code as i32,
                        error_message: "mock refusal".to_string(),
                    }),
                    item: None,
                }],
            },
            "kiapi.common.commands.UpdateItemsResponse",
        )
    }

    /// A KiCad holding the repro board that answers `refused` with `refusal`:
    /// an API status, or the message of an `AS_OK` reply. `GetItems` is
    /// refused only once a commit is open.
    async fn kicad_refusing(
        refused: &'static str,
        refusal: Result<prost_types::Any, (kiapi::common::ApiStatusCode, &'static str)>,
    ) -> Kicad {
        use crate::tools::pcb_board::board_mock::board_document;
        use kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode};

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join(ISSUE_96.board_name);
        std::fs::write(&board, ISSUE_96.board).unwrap();
        let store = Arc::new(Mutex::new(ItemStore {
            items: kiapi::common::commands::GetItemsResponse::decode(FOOTPRINTS)
                .unwrap()
                .items,
            ..Default::default()
        }));
        let sent = Arc::new(Mutex::new(Vec::new()));
        let (log, held) = (sent.clone(), store.clone());
        let documents = vec![board_document(&board.to_string_lossy())];
        let server = MockIpcServer::spawn("kicad-refusing-updates", move |request| {
            let command = request.message.expect("a command");
            let answer = |status: ApiStatusCode, error: &str, message| ApiResponse {
                status: Some(ApiResponseStatus {
                    status: status as i32,
                    error_message: error.to_string(),
                }),
                header: None,
                message,
            };
            let name = command_name(&command);
            let message = match name.as_str() {
                "GetOpenDocuments" => {
                    return answer(
                        ApiStatusCode::AsOk,
                        "",
                        Some(pack_any(
                            &kiapi::common::commands::GetOpenDocumentsResponse {
                                documents: documents.clone(),
                            },
                            "kiapi.common.commands.GetOpenDocumentsResponse",
                        )),
                    );
                }
                name if name == refused
                    && (name != "GetItems"
                        || log.lock().unwrap().iter().any(|sent| sent == "BeginCommit")) =>
                {
                    log.lock().unwrap().push(name.to_string());
                    return match &refusal {
                        Err((status, error)) => answer(*status, error, None),
                        Ok(message) => answer(ApiStatusCode::AsOk, "", Some(message.clone())),
                    };
                }
                "UpdateItems" => Some(update_answer(
                    kiapi::common::commands::ItemStatusCode::IscOk,
                )),
                "BeginCommit" => Some(pack_any(
                    &kiapi::common::commands::BeginCommitResponse {
                        id: Some(kiapi::common::types::Kiid {
                            value: "mock-commit".to_string(),
                        }),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                )),
                end if end.starts_with("EndCommit") => Some(pack_any(
                    &kiapi::common::commands::EndCommitResponse {},
                    "kiapi.common.commands.EndCommitResponse",
                )),
                _ => replay(&command).or_else(|| {
                    // The footprints, the one class `replay` leaves to the store.
                    (name == "GetItems")
                        .then(|| {
                            pack_any(
                                &kiapi::common::commands::GetItemsResponse {
                                    header: None,
                                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                                    items: held.lock().unwrap().items.clone(),
                                },
                                "kiapi.common.commands.GetItemsResponse",
                            )
                        })
                        .or_else(|| {
                            crate::tools::pcb_board::board_mock::empty_saved_board(&command)
                        })
                }),
            };
            log.lock().unwrap().push(name);
            answer(ApiStatusCode::AsOk, "", message)
        });
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        Kicad {
            _dir: dir,
            board,
            board_text: ISSUE_96.board,
            store,
            sent,
            handler,
            _server: server,
        }
    }

    /// #1882, #1922: KiCad itself refusing the `UpdateItems` of `tool`'s
    /// `what` is worded as KiCad's rejection. Its commit, if it opens one, is
    /// dropped, so an answer that says the request was refused is
    /// `plan_blocked` with nothing applied; one that does not explain itself
    /// stays a reported `handler_error`. `context` precedes KiCad's reason,
    /// and `commits` are the commit commands KiCad received.
    async fn assert_kicads_rejection_is_typed(
        tool: &str,
        arguments: Value,
        what: &str,
        context: &str,
        commits: &[&str],
    ) {
        use kiapi::common::ApiStatusCode::{AsBadRequest, AsTimeout, AsUnhandled};
        use kiapi::common::commands::ItemStatusCode::{IscImmutable, IscUnknown};

        for (refusal, status, cause) in [
            (
                Err((AsBadRequest, "mock KiCad refuses this update")),
                Some("AS_BAD_REQUEST"),
                "KiCad IPC error: mock KiCad refuses this update (AS_BAD_REQUEST)",
            ),
            (
                Err((AsUnhandled, "no handler")),
                Some("AS_UNHANDLED"),
                "KiCad IPC error: no handler (AS_UNHANDLED)",
            ),
            (
                Ok(update_answer(IscImmutable)),
                Some("ISC_IMMUTABLE"),
                "KiCad item update failed: mock refusal (ISC_IMMUTABLE)",
            ),
            (Err((AsTimeout, "timed out")), None, "(AS_TIMEOUT)"),
            (Ok(update_answer(IscUnknown)), None, "(ISC_UNKNOWN)"),
        ] {
            let kicad = kicad_refusing("UpdateItems", refusal).await;
            let reporter = crate::test_support::RecordingCaptureSink::install(&kicad.handler);
            let (is_error, body) = kicad.call(tool, arguments.clone()).await;
            assert!(is_error, "{cause}: {body:#}");
            let recovery = &body["recovery"];
            assert_eq!(recovery["retry_safe"], false, "{cause}: {body:#}");
            if let Some(status) = status {
                let reason = format!("{context}{cause}");
                assert_eq!(
                    body["error"],
                    json!({
                        "kind": "plan_blocked",
                        "operation": tool,
                        "reasons": [reason],
                    }),
                    "{body:#}"
                );
                assert_eq!(
                    body["message"],
                    format!(
                        "KiCAD rejected the {what} over IPC: {reason}. The board file was not \
                         modified — KiCAD is reachable and may hold this board open, so editing \
                         the file directly could be silently overwritten."
                    )
                );
                assert_eq!(recovery["mutation_outcome"], "none", "{body:#}");
                assert_eq!(recovery["evidence"]["status"], status, "{body:#}");
                assert!(reporter.captured().is_empty(), "{body:#}");
            } else {
                assert_eq!(body["error"]["kind"], "handler_error", "{cause}: {body:#}");
                assert!(
                    body["message"].as_str().unwrap().contains(cause),
                    "{body:#}"
                );
                assert_eq!(recovery["mutation_outcome"], "unknown", "{body:#}");
                assert_eq!(reporter.captured().len(), 1, "{body:#}");
            }
            assert_eq!(kicad.commits(), commits, "{:?}", kicad.sent.lock().unwrap());
            assert!(kicad.sent("UpdateItems"));
            assert_eq!(std::fs::read_to_string(&kicad.board).unwrap(), BOARD);
        }
    }

    #[tokio::test]
    async fn kicads_own_rejection_is_typed_and_keeps_its_wording() {
        let dropped = "KiCad batch failed; changes dropped: ";
        for (tool, arguments, what, context, commits) in [
            (
                "set_component_placements",
                r1_to(110.0, 90.0),
                "component placement batch",
                dropped,
                DROPPED,
            ),
            (
                "align_components",
                json!({ "references": ["R1"], "axis": "y", "value": 90.0 }),
                "alignment",
                dropped,
                DROPPED,
            ),
            (
                "move_component",
                json!({ "reference": "R1", "x": 110.0, "y": 90.0 }),
                "move",
                "",
                &[],
            ),
            (
                "rotate_component",
                json!({ "reference": "R1", "rotation": 90.0 }),
                "rotation",
                "",
                &[],
            ),
        ] {
            assert_kicads_rejection_is_typed(tool, arguments, what, context, commits).await;
        }
    }

    /// A read KiCad refuses, before the commit or inside it, or a commit it
    /// does not open, is not a refusal of the batch: the update was not sent,
    /// and the failure stays reported (#1882). Nor is a read a refusal of a
    /// move, which opens no commit (#1922).
    #[tokio::test]
    async fn a_refusal_before_the_update_is_not_a_refused_batch() {
        let refused = Err((kiapi::common::ApiStatusCode::AsBadRequest, "refused"));
        let no_document = Ok(pack_any(
            &kiapi::common::commands::GetItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsDocumentNotFound as i32,
                items: vec![],
            },
            "kiapi.common.commands.GetItemsResponse",
        ));
        let batch = ("set_component_placements", r1_to(110.0, 90.0));
        let single = (
            "move_component",
            json!({ "reference": "R1", "x": 110.0, "y": 90.0 }),
        );
        for ((tool, arguments), command, refusal, commits) in [
            (&single, "SaveDocumentToString", refused.clone(), &[][..]),
            (&batch, "SaveDocumentToString", refused.clone(), &[][..]),
            (&batch, "BeginCommit", refused.clone(), &["BeginCommit"][..]),
            (&batch, "GetItems", refused, DROPPED),
            (&batch, "GetItems", no_document, DROPPED),
        ] {
            let kicad = kicad_refusing(command, refusal).await;
            let reporter = crate::test_support::RecordingCaptureSink::install(&kicad.handler);
            let (is_error, body) = kicad.call(tool, arguments.clone()).await;
            assert!(is_error, "{command}: {body:#}");
            assert_eq!(
                body["error"]["kind"], "handler_error",
                "{command}: {body:#}"
            );
            assert_eq!(reporter.captured().len(), 1, "{command}: {body:#}");
            assert_eq!(kicad.commits(), commits, "{command}");
            assert!(!kicad.sent("UpdateItems"), "{command}");
        }
    }

    /// KiCad refusing to publish the batch, then dropping it, keeps nothing of
    /// it either (#1882).
    #[tokio::test]
    async fn a_refused_publish_that_is_dropped_is_a_refused_batch() {
        let refusal = Err((kiapi::common::ApiStatusCode::AsBadRequest, "no publish"));
        let kicad = kicad_refusing("EndCommit(commit)", refusal).await;
        let (is_error, body) = kicad
            .call("set_component_placements", r1_to(110.0, 90.0))
            .await;
        assert!(is_error, "{body:#}");
        assert_eq!(
            body["error"],
            json!({
                "kind": "plan_blocked",
                "operation": "set_component_placements",
                "reasons": ["failed to publish KiCad commit; changes dropped: KiCad IPC error: \
                             no publish (AS_BAD_REQUEST)"],
            }),
            "{body:#}"
        );
        assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body:#}");
        assert_eq!(
            kicad.commits(),
            ["BeginCommit", "EndCommit(commit)", "EndCommit(drop)"]
        );
    }

    /// #1287: right after KiCad's native flip, presence still calls R1's
    /// pads F.Cu copper. The check follows the pads' own layer lists, so a
    /// dry run onto the y = 80 tracks reports the B.Cu track (TB) the
    /// flipped pads would land on, never the F.Cu one (TF) underneath it.
    #[tokio::test]
    async fn a_move_right_after_a_flip_checks_the_new_layer() {
        let kicad = flipped_kicad().await;
        let (is_error, body) = kicad
            .call(
                "move_component",
                json!({ "reference": "R1", "x": 150.0, "y": 80.0, "dry_run": true }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(
            body["copper_check"]["coverage"]["layers"],
            json!(["B.Cu"]),
            "{body:#}"
        );
        assert_eq!(body["copper_check"]["coverage"]["pad_count"], 2, "{body:#}");
        assert_eq!(
            body["copper_check"]["conflicts"],
            json!([
                {
                    "reference": "R1",
                    "pad": "1",
                    "pad_net": "PA",
                    "layer": "B.Cu",
                    "item_kind": "track",
                    "item_uuid": "56b2a4b6-5afe-4ea4-8d0e-a34578a8df14",
                    "item_net": "TB",
                },
                {
                    "reference": "R1",
                    "pad": "2",
                    "pad_net": "PB",
                    "layer": "B.Cu",
                    "item_kind": "track",
                    "item_uuid": "56b2a4b6-5afe-4ea4-8d0e-a34578a8df14",
                    "item_net": "TB",
                },
            ]),
            "{body:#}"
        );
        kicad.assert_only_reads();
    }

    /// Helper for served tests on the `FLIPPED` capture that override only the
    /// `CheckPadstackPresenceOnLayers` response entries.
    async fn flipped_kicad_with_presence(
        mutate: impl Fn(&mut board_commands::PadstackPresenceResponse) + Send + 'static,
    ) -> Kicad {
        kicad_holding(&FLIPPED, move |command| {
            if any_type_name(command) == "kiapi.board.commands.CheckPadstackPresenceOnLayers" {
                let request =
                    board_commands::CheckPadstackPresenceOnLayers::decode(command.value.as_slice())
                        .unwrap();
                let mut answer =
                    board_commands::PadstackPresenceResponse::decode(FLIPPED.presence).unwrap();
                answer.entries.retain(|entry| {
                    request.items.contains(entry.item.as_ref().unwrap())
                        && request.layers.contains(&entry.layer)
                });
                mutate(&mut answer);
                return Some(pack_any(
                    &answer,
                    "kiapi.board.commands.PadstackPresenceResponse",
                ));
            }
            replay_from(&FLIPPED, command)
        })
        .await
    }

    /// Non-stale connectivity exclusion: when a pad's padstack lists B.Cu but
    /// KiCad's presence says `PspNotPresent` on B.Cu (and not present on F.Cu,
    /// so presence is not stale), the pad is excluded and produces no conflicts.
    #[tokio::test]
    async fn non_stale_not_present_excludes_listed_pad_layer() {
        let kicad = flipped_kicad_with_presence(|answer| {
            for entry in &mut answer.entries {
                entry.presence = board_commands::PadstackPresence::PspNotPresent as i32;
            }
        })
        .await;
        let (is_error, body) = kicad
            .call(
                "move_component",
                json!({ "reference": "R1", "x": 150.0, "y": 80.0, "dry_run": true }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(
            body["copper_check"]["coverage"]["layers"],
            json!([]),
            "{body:#}"
        );
        assert_eq!(body["copper_check"]["coverage"]["pad_count"], 0, "{body:#}");
        assert_eq!(body["copper_check"]["conflicts"], json!([]), "{body:#}");
        kicad.assert_only_reads();
    }

    /// Non-stale unlisted layer: when presence omits one pad's F.Cu entry and
    /// marks the other pad's F.Cu entry `PspUnknown` (while B.Cu is present),
    /// neither pad is stale and F.Cu is not tested because the padstacks list
    /// only B.Cu.
    #[tokio::test]
    async fn non_stale_missing_or_unknown_presence_skips_unlisted_layer() {
        let kicad = flipped_kicad_with_presence(|answer| {
            let mut saw_first_f_cu = false;
            let mut filtered = Vec::with_capacity(answer.entries.len());
            for mut entry in std::mem::take(&mut answer.entries) {
                if entry.layer == BoardLayer::BlFCu as i32 {
                    if !saw_first_f_cu {
                        saw_first_f_cu = true;
                        continue;
                    }
                    entry.presence = board_commands::PadstackPresence::PspUnknown as i32;
                } else if entry.layer == BoardLayer::BlBCu as i32 {
                    entry.presence = board_commands::PadstackPresence::PspPresent as i32;
                }
                filtered.push(entry);
            }
            answer.entries = filtered;
        })
        .await;
        let (is_error, body) = kicad
            .call(
                "move_component",
                json!({ "reference": "R1", "x": 150.0, "y": 80.0, "dry_run": true }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(
            body["copper_check"]["coverage"]["layers"],
            json!(["B.Cu"]),
            "{body:#}"
        );
        assert_eq!(body["copper_check"]["coverage"]["pad_count"], 2, "{body:#}");
        assert_eq!(
            body["copper_check"]["conflicts"],
            json!([
                {
                    "reference": "R1",
                    "pad": "1",
                    "pad_net": "PA",
                    "layer": "B.Cu",
                    "item_kind": "track",
                    "item_uuid": "56b2a4b6-5afe-4ea4-8d0e-a34578a8df14",
                    "item_net": "TB",
                },
                {
                    "reference": "R1",
                    "pad": "2",
                    "pad_net": "PB",
                    "layer": "B.Cu",
                    "item_kind": "track",
                    "item_uuid": "56b2a4b6-5afe-4ea4-8d0e-a34578a8df14",
                    "item_net": "TB",
                },
            ]),
            "{body:#}"
        );
        kicad.assert_only_reads();
    }

    /// Empty padstack fallback: when a pad carries no padstack layers, the
    /// check falls back to KiCad's presence answer alone (here F.Cu -> TF).
    #[tokio::test]
    async fn empty_padstack_layers_falls_back_to_presence() {
        let kicad = flipped_kicad().await;
        {
            let mut store = kicad.store.lock().unwrap();
            for item in &mut store.items {
                if any_type_name(item) != "kiapi.board.types.FootprintInstance" {
                    continue;
                }
                let mut footprint =
                    kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap();
                if let Some(definition) = footprint.definition.as_mut() {
                    for def_item in &mut definition.items {
                        if any_type_name(def_item) != "kiapi.board.types.Pad" {
                            continue;
                        }
                        let mut pad =
                            kiapi::board::types::Pad::decode(def_item.value.as_slice()).unwrap();
                        pad.pad_stack = None;
                        *def_item = pack_any(&pad, "kiapi.board.types.Pad");
                    }
                }
                *item = pack_any(&footprint, "kiapi.board.types.FootprintInstance");
            }
        }
        // With no layers listed, presence is not read as stale: a flip back
        // is checked, not refused.
        let (is_error, body) = kicad
            .call(
                "flip_component",
                json!({ "reference": "R1", "layer": "F.Cu", "dry_run": true }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["copper_check"]["coverage"]["pad_count"], 2, "{body:#}");
        let (is_error, body) = kicad
            .call(
                "move_component",
                json!({ "reference": "R1", "x": 150.0, "y": 80.0, "dry_run": true }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(
            body["copper_check"]["coverage"]["layers"],
            json!(["F.Cu"]),
            "{body:#}"
        );
        assert_eq!(body["copper_check"]["coverage"]["pad_count"], 2, "{body:#}");
        assert_eq!(
            body["copper_check"]["conflicts"],
            json!([
                {
                    "reference": "R1",
                    "pad": "1",
                    "pad_net": "PA",
                    "layer": "F.Cu",
                    "item_kind": "track",
                    "item_uuid": "a5a6d53a-3069-437c-94e3-4554740803d0",
                    "item_net": "TF",
                },
                {
                    "reference": "R1",
                    "pad": "2",
                    "pad_net": "PB",
                    "layer": "F.Cu",
                    "item_kind": "track",
                    "item_uuid": "a5a6d53a-3069-437c-94e3-4554740803d0",
                    "item_net": "TF",
                },
            ]),
            "{body:#}"
        );
        kicad.assert_only_reads();
    }

    /// KiCad holding the #261 board, answering `FlipItems` as KiCad did:
    /// the footprints become the ones it held after the flip.
    async fn flip_261_kicad(busy_ends: usize) -> Kicad {
        const AFTER: &[u8] = include_bytes!(
            "../../../copperpour-core/tests/fixtures/issue_261_flip_footprints_after.ipc.bin"
        );
        kicad_holding_store(&FLIP_261, busy_ends, |command, store| {
            if command_name(command) == "EndCommit(drop)" {
                store.items =
                    kiapi::common::commands::GetItemsResponse::decode(FLIP_261.footprints)
                        .unwrap()
                        .items;
            }
            if any_type_name(command) != "kiapi.board.commands.FlipItems" {
                return replay_from(&FLIP_261, command);
            }
            store.items = kiapi::common::commands::GetItemsResponse::decode(AFTER)
                .unwrap()
                .items;
            let flipped = store
                .items
                .iter()
                .find(|item| {
                    let footprint =
                        kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
                            .unwrap();
                    super::footprint_reference(&footprint) == "R1"
                })
                .cloned();
            Some(pack_any(
                &board_commands::FlipItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    flipped_items: vec![board_commands::ItemFlipResult {
                        status: Some(kiapi::common::commands::ItemStatus {
                            code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                            error_message: String::new(),
                        }),
                        item: flipped,
                    }],
                },
                "kiapi.board.commands.FlipItemsResponse",
            ))
        })
        .await
    }

    /// The (KIID, kind, net after) of each via and track KiCad re-netted
    /// when it flipped R1 (`issue_261_flip.README.md`), read from its own
    /// answers before and after the flip.
    fn renetted_by_kicads_flip() -> Vec<(String, &'static str, String)> {
        fn nets<M: Message + Default>(
            bytes: &[u8],
            id_net: impl Fn(&M) -> (String, String),
        ) -> Vec<(String, String)> {
            kiapi::common::commands::GetItemsResponse::decode(bytes)
                .unwrap()
                .items
                .iter()
                .map(|item| id_net(&M::decode(item.value.as_slice()).unwrap()))
                .collect()
        }
        let via = |via: &kiapi::board::types::Via| {
            (via.id.clone().unwrap().value, via.net.clone().unwrap().name)
        };
        let track = |track: &kiapi::board::types::Track| {
            (
                track.id.clone().unwrap().value,
                track.net.clone().unwrap().name,
            )
        };
        let mut renetted = Vec::new();
        for (kind, before, after) in [
            (
                "via",
                nets(FLIP_261.vias, via),
                nets(
                    include_bytes!(
                        "../../../copperpour-core/tests/fixtures/issue_261_flip_vias_after.ipc.bin"
                    ),
                    via,
                ),
            ),
            (
                "track",
                nets(FLIP_261.tracks, track),
                nets(
                    include_bytes!(
                        "../../../copperpour-core/tests/fixtures/issue_261_flip_tracks_after.ipc.bin"
                    ),
                    track,
                ),
            ),
        ] {
            assert_eq!(before.len(), after.len());
            for ((id, net), (id_after, net_after)) in before.into_iter().zip(after) {
                assert_eq!(id, id_after);
                if net != net_after {
                    renetted.push((id, kind, net_after));
                }
            }
        }
        renetted
    }

    /// The (KIID, kind, pad net) of each conflict, each on B.Cu with NET_C
    /// copper.
    fn flip_conflicts(check: &Value) -> Vec<(String, &'static str, String)> {
        check["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|conflict| {
                assert_eq!(conflict["reference"], "R1", "{conflict}");
                assert_eq!(conflict["layer"], "B.Cu", "{conflict}");
                assert_eq!(conflict["item_net"], "NET_C", "{conflict}");
                let kind = match conflict["item_kind"].as_str().unwrap() {
                    "via" => "via",
                    "track" => "track",
                    other => panic!("{other}"),
                };
                (
                    conflict["item_uuid"].as_str().unwrap().to_string(),
                    kind,
                    conflict["pad_net"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn held_layer(kicad: &Kicad, reference: &str) -> i32 {
        let store = kicad.store.lock().unwrap();
        store
            .items
            .iter()
            .map(|item| {
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap()
            })
            .find(|footprint| super::footprint_reference(footprint) == reference)
            .unwrap()
            .layer
    }

    /// Flipped to B.Cu, R1's pads land on the via and the track KiCad then
    /// re-nets to their nets (#261): the flip is refused naming exactly
    /// those, and only reads reach KiCad.
    #[tokio::test]
    async fn a_flip_onto_another_nets_copper_is_refused() {
        let kicad = flip_261_kicad(0).await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&kicad.handler);
        let (is_error, body) = kicad
            .call(
                "flip_component",
                json!({ "reference": "R1", "layer": "B.Cu" }),
            )
            .await;
        assert!(is_error, "{body:#}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
        assert_eq!(body["error"]["operation"], "flip_component", "{body:#}");
        assert_eq!(
            body["error"]["reasons"].as_array().map(Vec::len),
            Some(2),
            "{body:#}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("Nothing was moved"),
            "{body:#}"
        );
        let mut found = flip_conflicts(&body["copper_check"]);
        let mut renetted = renetted_by_kicads_flip();
        found.sort();
        renetted.sort();
        assert_eq!(renetted.len(), 2);
        assert_eq!(found, renetted, "{body:#}");
        assert!(reporter.captured().is_empty(), "{body:#}");
        kicad.assert_only_reads();
        assert_eq!(
            held_layer(&kicad, "R1"),
            BoardLayer::BlFCu as i32,
            "R1 was not flipped"
        );
        assert_eq!(
            std::fs::read_to_string(&kicad.board).unwrap(),
            FLIP_261.board
        );
    }

    /// A dry run reports the same check and R1's held and flipped pose, and
    /// flips nothing; allowed, the conflicts are flipped onto and reported.
    #[tokio::test]
    async fn a_flip_dry_runs_and_applies_allowed_conflicts() {
        let kicad = flip_261_kicad(0).await;
        let (is_error, body) = kicad
            .call(
                "flip_component",
                json!({ "reference": "R1", "layer": "B.Cu", "dry_run": true }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["dry_run"], true, "{body:#}");
        assert_eq!(body["copper_check"]["conflict_count"], 2, "{body:#}");
        assert_eq!(body["copper_check"]["coverage"]["layers"], json!(["B.Cu"]));
        assert_eq!(
            body["placements"],
            json!([{
                "reference": "R1",
                "current": { "x": 110.0, "y": 95.0, "rotation": 45.0, "layer": "F.Cu" },
                "target": { "x": 110.0, "y": 95.0, "rotation": -45.0, "layer": "B.Cu" },
            }]),
            "{body:#}"
        );
        kicad.assert_only_reads();

        let (is_error, body) = kicad
            .call(
                "flip_component",
                json!({ "reference": "R1", "layer": "B.Cu", "allow_copper_conflicts": true }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert!(kicad.sent("FlipItems"));
        assert_eq!(held_layer(&kicad, "R1"), BoardLayer::BlBCu as i32);
        assert_eq!(body["layer"], "B.Cu", "{body:#}");
        assert_eq!(body["copper_check"]["conflict_count"], 2, "{body:#}");
        assert!(
            body["warning"]
                .as_str()
                .unwrap()
                .contains("allow_copper_conflicts"),
            "{body:#}"
        );
    }

    /// A footprint already on the requested side does not move, so its pads
    /// are not tested where a flip would put them.
    #[tokio::test]
    async fn a_footprint_already_on_the_side_is_not_checked() {
        let kicad = flip_261_kicad(0).await;
        let (is_error, body) = kicad
            .call(
                "flip_component",
                json!({ "reference": "R1", "layer": "F.Cu" }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["already_on_layer"], true, "{body:#}");
        assert_eq!(body["copper_check"]["status"], "clear", "{body:#}");
        assert_eq!(body["copper_check"]["coverage"]["pad_count"], 0, "{body:#}");
        assert!(!kicad.sent("FlipItems"));
    }

    /// #1641: after the 45° flip, the old outlines miss both pads. Moving
    /// R1 to (120.583, 100.583) would put pad 1 on the NET_C via at (120, 100).
    #[tokio::test]
    async fn stale_pad_outlines_block_live_placements() {
        let reason = "the copper check could not complete, so nothing was moved: KiCad's \
                      outline of R1 pad 1 on B.Cu misses its live position; save the board \
                      and reopen it in KiCad, then retry";
        for (tool, what, arguments) in [
            (
                "move_component",
                "move",
                json!({ "reference": "R1", "x": 120.583, "y": 100.583 }),
            ),
            (
                "set_component_placements",
                "component placement batch",
                json!({
                    "placements": [{ "reference": "R1", "x": 120.583, "y": 100.583, "rotation": -45 }],
                    "allow_copper_conflicts": true
                }),
            ),
            (
                "align_components",
                "alignment",
                json!({ "references": ["R1"], "axis": "x", "value": 120.583, "dry_run": true }),
            ),
            (
                "rotate_component",
                "rotation",
                json!({ "reference": "R1", "rotation": 0, "dry_run": true }),
            ),
        ] {
            let kicad = kicad_holding(&FLIP_261_AFTER, |command| {
                replay_from(&FLIP_261_AFTER, command)
            })
            .await;
            let reporter = crate::test_support::RecordingCaptureSink::install(&kicad.handler);
            let (is_error, body) = kicad.call(tool, arguments).await;
            assert!(is_error, "{tool}: {body:#}");
            assert!(reporter.captured().is_empty(), "{tool}: {body:#}");
            kicad.assert_own_refusal(
                &body,
                what,
                reason,
                json!({ "kind": "plan_blocked", "operation": tool, "reasons": [reason] }),
                &[],
            );
            kicad.assert_only_reads();
        }
    }

    #[tokio::test]
    async fn a_staged_flip_cannot_confirm_the_requested_side() {
        let kicad = flip_261_kicad(2).await;
        let reports = crate::test_support::RecordingCaptureSink::install(&kicad.handler);
        let back = json!({"reference":"R1","layer":"B.Cu","allow_copper_conflicts":true});
        let front = json!({"reference":"R1","layer":"F.Cu","allow_copper_conflicts":true});
        let (failed, first) = kicad.call("flip_component", back.clone()).await;
        assert!(failed, "{first}");
        assert_eq!(first["error"]["kind"], "ipc_outcome_unknown", "{first}");
        assert!(
            first["message"]
                .as_str()
                .unwrap()
                .contains("rollback also failed"),
            "{first}"
        );
        assert_eq!(first["recovery"]["retry_safe"], false);
        assert_eq!(held_layer(&kicad, "R1"), BoardLayer::BlBCu as i32);
        let (failed, repeated) = kicad.call("flip_component", back).await;
        assert!(failed, "{repeated}");
        assert_eq!(repeated["error"]["kind"], "ipc_outcome_unknown");
        assert!(
            repeated["message"]
                .as_str()
                .unwrap()
                .contains("staged changes")
        );
        assert_eq!(repeated["recovery"]["retry_safe"], false);
        assert_eq!(
            kicad.commits(),
            ["BeginCommit", "EndCommit(commit)", "EndCommit(drop)"]
        );

        let (blocked, cleanup) = kicad
            .call("edit_component", json!({"reference":"R1","value":"47k"}))
            .await;
        assert!(blocked, "{cleanup}");
        assert_eq!(cleanup["error"]["kind"], "ipc_outcome_unknown", "{cleanup}");
        assert!(
            cleanup["message"]
                .as_str()
                .unwrap()
                .contains("staged changes")
        );
        assert!(!kicad.sent("UpdateItems"));
        assert_eq!(held_layer(&kicad, "R1"), BoardLayer::BlFCu as i32);
        let (failed, fresh) = kicad.call("flip_component", front).await;
        assert!(!failed && fresh["already_on_layer"] == true, "{fresh}");
        assert_eq!(
            kicad.commits(),
            [
                "BeginCommit",
                "EndCommit(commit)",
                "EndCommit(drop)",
                "EndCommit(drop)"
            ]
        );
        assert!(reports.captured().is_empty());
    }

    /// R1 just flipped to B.Cu: KiCad holds it there, but still answers its
    /// pads' outlines as before the flip, byte for byte
    /// (`issue_261_flip.README.md`), and the outlines miss the pads. Here its
    /// pads have copper on both sides and presence is answered as fresh, so
    /// only the outlines show it, as for a through-hole pad.
    async fn after_flip_with_two_sided_pads() -> Kicad {
        let kicad = kicad_holding(&FLIP_261_AFTER, |command| {
            if any_type_name(command) == "kiapi.board.commands.CheckPadstackPresenceOnLayers" {
                let request =
                    board_commands::CheckPadstackPresenceOnLayers::decode(command.value.as_slice())
                        .unwrap();
                let entries = request
                    .items
                    .iter()
                    .flat_map(|item| {
                        request
                            .layers
                            .iter()
                            .map(|&layer| board_commands::PadstackPresenceEntry {
                                item: Some(item.clone()),
                                layer,
                                presence: board_commands::PadstackPresence::PspPresent as i32,
                            })
                    })
                    .collect();
                return Some(pack_any(
                    &board_commands::PadstackPresenceResponse { entries },
                    "kiapi.board.commands.PadstackPresenceResponse",
                ));
            }
            replay_from(&FLIP_261_AFTER, command)
        })
        .await;
        edit_r1_pads(&kicad, |pad| {
            pad.pad_stack.as_mut().unwrap().layers =
                vec![BoardLayer::BlFCu as i32, BoardLayer::BlBCu as i32];
        });
        kicad
    }

    /// Change every pad of the footprints KiCad holds.
    fn edit_r1_pads(kicad: &Kicad, edit: impl Fn(&mut kiapi::board::types::Pad)) {
        for item in &mut kicad.store.lock().unwrap().items {
            let mut footprint =
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap();
            for def_item in &mut footprint.definition.as_mut().unwrap().items {
                if any_type_name(def_item) != "kiapi.board.types.Pad" {
                    continue;
                }
                let mut pad = kiapi::board::types::Pad::decode(def_item.value.as_slice()).unwrap();
                edit(&mut pad);
                *def_item = pack_any(&pad, "kiapi.board.types.Pad");
            }
            *item = pack_any(&footprint, "kiapi.board.types.FootprintInstance");
        }
    }

    /// The refusal a second flip of R1 gets when KiCad's answers for its pad
    /// 1 on `layer` are those from before the first flip.
    fn assert_stale_flip_refused(kicad: &Kicad, body: &Value, layer: &str) {
        let reason = format!(
            "the copper check could not complete, so nothing was moved: KiCad still answers R1 \
             pad 1 on {layer} as before an earlier flip, so where this flip puts it cannot be \
             read; save the board and reopen it in KiCad, then flip again"
        );
        kicad.assert_own_refusal(
            body,
            "footprint flip",
            &reason,
            json!({ "kind": "plan_blocked", "operation": "footprint flip", "reasons": [reason] }),
            &[],
        );
        kicad.assert_only_reads();
    }

    /// The stale outlines alone refuse flipping R1 back, before any commit,
    /// even with conflicts allowed.
    #[tokio::test]
    async fn a_second_flip_on_stale_outlines_is_refused() {
        let kicad = after_flip_with_two_sided_pads().await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&kicad.handler);
        let (is_error, body) = kicad
            .call(
                "flip_component",
                json!({ "reference": "R1", "layer": "F.Cu", "allow_copper_conflicts": true }),
            )
            .await;
        assert!(is_error, "{body:#}");
        assert!(reporter.captured().is_empty(), "{body:#}");
        assert_stale_flip_refused(&kicad, &body, "F.Cu");
    }

    /// Flipped at 0°, R1's pads land where they were (`issue_1287_flip.README.md`),
    /// so its stale outlines still cover them; KiCad's stale presence, which
    /// contradicts the pads' layers, still shows flipping back cannot be
    /// checked.
    #[tokio::test]
    async fn a_second_flip_on_stale_presence_is_refused() {
        let kicad = flipped_kicad().await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&kicad.handler);
        let (is_error, body) = kicad
            .call(
                "flip_component",
                json!({ "reference": "R1", "layer": "F.Cu" }),
            )
            .await;
        assert!(is_error, "{body:#}");
        assert!(reporter.captured().is_empty(), "{body:#}");
        assert_stale_flip_refused(&kicad, &body, "B.Cu");
    }

    /// A pad whose copper is drawn off its centre need not cover its own
    /// position, so its outline is not read as stale: the flip is checked.
    #[tokio::test]
    async fn an_off_centre_pad_is_not_read_as_stale() {
        let kicad = after_flip_with_two_sided_pads().await;
        edit_r1_pads(&kicad, |pad| {
            for layer in &mut pad.pad_stack.as_mut().unwrap().copper_layers {
                layer.offset = Some(kiapi::common::types::Vector2 {
                    x_nm: 0,
                    y_nm: 1_000_000,
                });
            }
        });
        let (is_error, body) = kicad
            .call(
                "flip_component",
                json!({ "reference": "R1", "layer": "F.Cu", "dry_run": true }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["copper_check"]["coverage"]["pad_count"], 2, "{body:#}");
        kicad.assert_only_reads();
    }

    #[tokio::test]
    async fn a_flip_checks_the_footprint_its_kiid_pins() {
        let kicad = layers_kicad().await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&kicad.handler);
        let (is_error, body) = kicad
            .call(
                "flip_component",
                json!({ "reference": "R4", "layer": "B.Cu" }),
            )
            .await;
        assert!(is_error, "{body:#}");
        assert_eq!(body["error"]["kind"], "ambiguous_target", "{body:#}");
        assert_eq!(
            body["error"]["candidates"],
            json!([
                "2993f792-3538-491c-8562-7f4ddf1bda89",
                "6ea2d124-a80b-4cd3-8c60-41f694f347ef"
            ]),
            "{body:#}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("flip_component refused"),
            "{body:#}"
        );
        assert!(reporter.captured().is_empty(), "{body:#}");
        let (is_error, body) = kicad
            .call(
                "flip_component",
                json!({
                    "reference": "R4",
                    "kiid": "6ea2d124-a80b-4cd3-8c60-41f694f347ef",
                    "layer": "B.Cu",
                    "dry_run": true,
                }),
            )
            .await;
        assert!(!is_error, "{body:#}");
        assert_eq!(
            body["placements"][0]["current"],
            json!({ "x": 125.0, "y": 110.0, "rotation": 0.0, "layer": "F.Cu" }),
            "{body:#}"
        );
        kicad.assert_only_reads();
    }
}
