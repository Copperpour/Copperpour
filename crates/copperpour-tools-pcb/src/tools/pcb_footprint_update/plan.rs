use super::apply::{FieldEffectsChange, Resets, build_updated_instance};
use super::library_footprint::parse_library_footprint;
use super::normalize::normalized_overrides;
use crate::hex::encode_hex;
use crate::mcp::protocol::CallToolResult;
use crate::tools::library_footprint::{carries_kicad_10_0_7_fields, carries_net_ties};
use anyhow::Result;
use copperpour_ipc::proto::kiapi;
use copperpour_sexp::layers::CopperStack;
use prost::Message;
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ChangedDomain {
    Pads,
    Graphics,
    Attributes,
    Metadata,
    Models,
    TextEffects,
    ClearanceOverrides,
    /// The footprint's net-tie pad groups: which pads it may short (#85).
    NetTies,
    /// The footprint's rule areas (#1047).
    RuleAreas,
}

/// Every caller input that shapes the plan, so each is part of its revision.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(super) struct UpdateFilters {
    pub(super) references: Option<BTreeSet<String>>,
    pub(super) library_ids: Option<BTreeSet<String>>,
    #[serde(flatten)]
    pub(super) resets: Resets,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ArgumentError {
    pub(super) field: String,
    pub(super) reason: String,
}

impl std::fmt::Display for ArgumentError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.field, self.reason)
    }
}

impl std::error::Error for ArgumentError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PlanStatus {
    Ready,
    Noop,
    Conflict,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(super) struct CountPair {
    pub(super) planned: usize,
    pub(super) applied: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(super) struct UpdateCoverage {
    pub(super) selected: CountPair,
    pub(super) changed: CountPair,
    pub(super) unchanged: CountPair,
    pub(super) skipped_unlinked: CountPair,
    /// Footprints left out, each listed in `skipped_footprints` (#1164).
    pub(super) skipped_footprint: CountPair,
    pub(super) conflicts: CountPair,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct PreservedState {
    pub(super) position: bool,
    pub(super) rotation: bool,
    pub(super) layer: bool,
    pub(super) locked: bool,
    pub(super) kiid: bool,
    pub(super) symbol_path: bool,
    pub(super) pad_nets: bool,
    pub(super) instance_overrides: bool,
}

impl PreservedState {
    /// Derived by comparing the rebuilt instance against the one read from
    /// the board — never asserted from policy. If a future change to
    /// `build_updated_instance` stops carrying one of these across, the
    /// response says so instead of echoing the intent.
    pub(super) fn derive(
        current: &kiapi::board::types::FootprintInstance,
        updated: &kiapi::board::types::FootprintInstance,
        old_nets: &BTreeMap<String, kiapi::board::types::Net>,
    ) -> Self {
        let new_pads: Vec<kiapi::board::types::Pad> = updated
            .definition
            .iter()
            .flat_map(|definition| definition.items.iter())
            .filter(|item| item.type_url.ends_with("kiapi.board.types.Pad"))
            .filter_map(|item| kiapi::board::types::Pad::decode(item.value.as_slice()).ok())
            .collect();
        let angle_microdeg = |angle: Option<&kiapi::common::types::Angle>| {
            let deg = angle.map(|a| a.value_degrees).unwrap_or(0.0);
            ((deg.rem_euclid(360.0) * 1e6).round() as i64).rem_euclid(360_000_000)
        };
        let pad_nets = old_nets.iter().all(|(number, expected)| {
            let mut saw_pad = false;
            for pad in new_pads.iter().filter(|pad| pad.number == *number) {
                saw_pad = true;
                if pad.net.as_ref().map(|net| net.name.as_str()) != Some(expected.name.as_str()) {
                    return false;
                }
            }
            saw_pad
        });
        Self {
            position: updated.position == current.position,
            rotation: angle_microdeg(updated.orientation.as_ref())
                == angle_microdeg(current.orientation.as_ref()),
            layer: updated.layer == current.layer,
            locked: updated.locked == current.locked,
            kiid: updated.id == current.id,
            symbol_path: updated.symbol_path == current.symbol_path
                && updated.symbol_sheet_name == current.symbol_sheet_name
                && updated.symbol_sheet_filename == current.symbol_sheet_filename,
            pad_nets,
            instance_overrides: normalized_overrides(updated.overrides.as_ref())
                == normalized_overrides(current.overrides.as_ref()),
        }
    }

    /// Names of properties planned as preserved that did not hold in `observed`.
    pub(super) fn lost_fields(&self, observed: &Self) -> Vec<&'static str> {
        let checks = [
            ("position", self.position, observed.position),
            ("rotation", self.rotation, observed.rotation),
            ("layer", self.layer, observed.layer),
            ("locked", self.locked, observed.locked),
            ("kiid", self.kiid, observed.kiid),
            ("symbol_path", self.symbol_path, observed.symbol_path),
            ("pad_nets", self.pad_nets, observed.pad_nets),
            (
                "instance_overrides",
                self.instance_overrides,
                observed.instance_overrides,
            ),
        ];
        checks
            .into_iter()
            .filter_map(|(name, planned, actual)| (planned && !actual).then_some(name))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct PlannedUpdate {
    pub(super) reference: String,
    pub(super) library_id: String,
    /// Not reported; the group guard and post-commit readback look the footprint up by it.
    #[serde(skip)]
    pub(super) kiid: String,
    pub(super) changed_domains: BTreeSet<ChangedDomain>,
    /// The plan treats the saved graphics as equivalent, but the replacement
    /// carries the immediate IPC coordinates. Verify those after the commit.
    #[serde(skip)]
    pub(super) verify_reloaded_graphics: bool,
    pub(super) preserved: PreservedState,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) text_effects: Vec<FieldEffectsChange>,
    /// Not reported; the apply holds the board to them when it changes them.
    #[serde(skip)]
    pub(super) net_ties: Vec<kiapi::board::types::NetTieDefinition>,
    /// Not reported; post-commit readback compares observed state against this snapshot (#85).
    #[serde(skip)]
    pub(super) before: kiapi::board::types::FootprintInstance,
    /// Not reported; normalized pad definitions to confirm after a pad metadata update.
    #[serde(skip)]
    pub(super) expected_pads: Option<Vec<Vec<Vec<u8>>>>,
    /// Not reported; normalized rule areas to confirm after the update.
    #[serde(skip)]
    pub(super) expected_rule_areas: Option<Vec<Vec<u8>>>,
    /// Not reported; post-commit readback derives observed `preserved.pad_nets` from this.
    #[serde(skip)]
    pub(super) old_nets: BTreeMap<String, kiapi::board::types::Net>,
    /// Not reported in the change; an applied response notes it (#949).
    #[serde(skip)]
    pub(super) sends_open_polygon: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct UpdateDiagnostic {
    pub(super) code: String,
    pub(super) message: String,
    pub(super) reference: Option<String>,
}

#[derive(Debug)]
pub(super) struct UpdatePlan {
    pub(super) status: PlanStatus,
    pub(super) plan_revision: String,
    pub(super) coverage: UpdateCoverage,
    pub(super) changes: Vec<PlannedUpdate>,
    pub(super) diagnostics: Vec<UpdateDiagnostic>,
    /// Footprints the plan leaves out, each with why; the rest is refreshed,
    /// as KiCad's Update Footprints from Library does (#1164).
    pub(super) skipped_footprints: Vec<UpdateDiagnostic>,
    pub(super) prepared_items: Vec<prost_types::Any>,
}

/// Hash one skipped footprint into a plan revision, so a footprint that
/// becomes buildable (or stops being) between dry run and apply makes the
/// apply's revision differ.
fn hash_skipped(hasher: &mut Sha256, skipped: &UpdateDiagnostic) {
    for part in [
        "skipped",
        skipped.code.as_str(),
        skipped.reference.as_deref().unwrap_or(""),
        skipped.message.as_str(),
    ] {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
}

/// KiCad 10.0.8's API replaces a footprint with one built from the
/// `FootprintInstance`, which carries no owned groups (`FOOTPRINT::Serialize`),
/// so a target that owns one is skipped, and the plan is refused if whether
/// one does can't be read. Read on every call, so apply rechecks; a skip
/// changes the plan revision, so the apply of a plan made before it is stale.
pub(super) fn refuse_group_replacements(
    client: &copperpour_ipc::KiCadIpcClient,
    document: &kiapi::common::types::DocumentSpecifier,
    plan: &mut UpdatePlan,
) -> Result<()> {
    if plan.status != PlanStatus::Ready {
        return Ok(());
    }
    let board_text = client.save_document_to_string_in(document.clone())?;
    apply_owned_groups(plan, owned_groups(&board_text, &plan.changes));
    Ok(())
}

/// Skip each change whose footprint owns a group, then refuse the plan if
/// any footprint's groups could not be read.
pub(super) fn apply_owned_groups(plan: &mut UpdatePlan, groups: OwnedGroups) {
    if !groups.owners.is_empty() {
        let mut hasher = Sha256::new();
        hasher.update(plan.plan_revision.as_bytes());
        for owner in groups.owners {
            if let Some(index) = plan
                .changes
                .iter()
                .position(|change| Some(&change.reference) == owner.reference.as_ref())
            {
                plan.changes.remove(index);
                plan.prepared_items.remove(index);
                plan.coverage.changed.planned -= 1;
            }
            hash_skipped(&mut hasher, &owner);
            plan.coverage.skipped_footprint.planned += 1;
            plan.skipped_footprints.push(owner);
        }
        plan.plan_revision = encode_hex(&hasher.finalize());
        if plan.changes.is_empty() {
            plan.status = PlanStatus::Noop;
        }
    }
    if !groups.unknown.is_empty() {
        plan.status = PlanStatus::Conflict;
        plan.coverage.conflicts.planned += groups.unknown.len();
        plan.coverage.changed.planned = 0;
        plan.changes.clear();
        plan.prepared_items.clear();
        plan.diagnostics.extend(groups.unknown);
    }
}

/// What `board_text` says about the groups the planned footprints own.
#[derive(Debug, Default)]
pub(super) struct OwnedGroups {
    /// Footprints that own a group: skipped, each with why.
    pub(super) owners: Vec<UpdateDiagnostic>,
    /// Whether a footprint owns a group could not be read: the plan is refused.
    pub(super) unknown: Vec<UpdateDiagnostic>,
}

/// Sort each change whose footprint owns a group in `board_text`, or whose
/// groups can't be read there, into [`OwnedGroups`].
pub(super) fn owned_groups(board_text: &str, changes: &[PlannedUpdate]) -> OwnedGroups {
    let finding = |reference: Option<&String>, message: String| UpdateDiagnostic {
        code: "footprint_children_not_carried".to_string(),
        message,
        reference: reference.cloned(),
    };
    let board = copperpour_sexp::parse_sexp(board_text);
    let groups = match board
        .as_ref()
        .map_err(|error| error.to_string())
        .and_then(|board| {
            copperpour_sexp::board::footprint_owned_group_counts(board)
                .map_err(|error| error.to_string())
        }) {
        Ok(groups) => groups,
        Err(error) => {
            return OwnedGroups {
                owners: Vec::new(),
                unknown: vec![finding(
                    None,
                    format!(
                        "could not determine whether the footprints to refresh own groups: \
                         {error}"
                    ),
                )],
            };
        }
    };
    let mut found = OwnedGroups::default();
    for change in changes {
        let reference = &change.reference;
        match groups.get(change.kiid.as_str()) {
            Some(0) => {}
            Some(count) => found.owners.push(finding(
                Some(reference),
                format!(
                    "{reference} owns {count} group{}, which KiCad drops when its API updates \
                     a footprint; refresh {reference} with KiCad's Update Footprints from \
                     Library",
                    if *count == 1 { "" } else { "s" }
                ),
            )),
            None => found.unknown.push(finding(
                Some(reference),
                format!(
                    "{reference} ({}) is not in the board KiCad wrote, so whether it owns \
                     groups is unknown; run the dry run again",
                    change.kiid
                ),
            )),
        }
    }
    found
}

pub(super) fn snapshot_routed_nets(
    client: &copperpour_ipc::KiCadIpcClient,
    document: kiapi::common::types::DocumentSpecifier,
) -> Result<BTreeSet<String>> {
    use kiapi::common::types::KiCadObjectType as ObjectType;

    let mut routed = BTreeSet::new();
    for item in client.get_items_in(document.clone(), ObjectType::KotPcbTrace)? {
        if let Ok(track) = kiapi::board::types::Track::decode(item.value.as_slice())
            && let Some(net) = track.net.filter(|net| !net.name.is_empty())
        {
            routed.insert(net.name);
        }
    }
    for item in client.get_items_in(document.clone(), ObjectType::KotPcbArc)? {
        if let Ok(arc) = kiapi::board::types::Arc::decode(item.value.as_slice())
            && let Some(net) = arc.net.filter(|net| !net.name.is_empty())
        {
            routed.insert(net.name);
        }
    }
    for item in client.get_items_in(document.clone(), ObjectType::KotPcbVia)? {
        if let Ok(via) = kiapi::board::types::Via::decode(item.value.as_slice())
            && let Some(net) = via.net.filter(|net| !net.name.is_empty())
        {
            routed.insert(net.name);
        }
    }
    // A copper zone is copper on its own net only, and a rule area on none,
    // as in `update_pcb_from_schematic` (#779, #102).
    let mut unreadable_zone = false;
    for item in client.get_items_in(document.clone(), ObjectType::KotPcbZone)? {
        match super::zone_net(item.value.as_slice()) {
            super::ZoneNet::Copper(net) => {
                if !net.name.is_empty() {
                    routed.insert(net.name);
                }
            }
            super::ZoneNet::RuleArea => {}
            super::ZoneNet::Unreadable => unreadable_zone = true,
        }
    }
    if unreadable_zone {
        // A zone whose net cannot be read could pour any net.
        routed.extend(
            client
                .get_nets_in(document)?
                .into_iter()
                .filter(|net| !net.name.is_empty())
                .map(|net| net.name),
        );
    }
    Ok(routed)
}

/// The note for each planned change a committed refresh sent with a polygon
/// KiCad holds open until the board is reopened (#949).
pub(super) fn reopen_notes(plan: &UpdatePlan) -> impl Iterator<Item = UpdateDiagnostic> + '_ {
    plan.changes
        .iter()
        .filter(|change| change.sends_open_polygon)
        .map(|change| UpdateDiagnostic {
            code: super::REOPEN_FOR_DRC.to_string(),
            message: super::reopen_for_drc_message(1),
            reference: Some(change.reference.clone()),
        })
}

/// What a refresh call did, for its answer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Reply {
    /// A dry run, or a plan refused before anything was sent.
    Preview,
    /// An apply whose plan had nothing to send.
    NothingToApply,
    /// An apply whose footprints KiCad took.
    Applied,
}

/// A reply's `coverage`, the same keys in every reply built from a plan.
pub(super) fn coverage_json(coverage: &UpdateCoverage) -> serde_json::Value {
    json!({
        "transport": "live_kicad_ipc",
        "atomicity": "single_kicad_undo_commit",
        "selected": coverage.selected,
        "changed": coverage.changed,
        "unchanged": coverage.unchanged,
        "skipped_unlinked": coverage.skipped_unlinked,
        "skipped_footprint": coverage.skipped_footprint,
        "conflicts": coverage.conflicts
    })
}

pub(super) fn plan_response(plan: &UpdatePlan, reply: Reply, board: &Path) -> CallToolResult {
    use crate::outcome::{self, OutcomeStatus};

    let applied = reply == Reply::Applied;

    // Only an apply has sent the footprints, so only it notes each one KiCad
    // holds with an open polygon until the board is reopened (#949).
    let reopen = reopen_notes(plan).filter(|_| applied);
    let diagnostics: Vec<UpdateDiagnostic> =
        plan.diagnostics.iter().cloned().chain(reopen).collect();
    let result = CallToolResult::json(&json!({
        "status": if applied {
            "applied"
        } else {
            match plan.status {
                PlanStatus::Ready => "ready",
                PlanStatus::Noop => "noop",
                PlanStatus::Conflict => "conflict",
            }
        },
        "plan_revision": plan.plan_revision,
        "coverage": coverage_json(&plan.coverage),
        "changes": plan.changes,
        "diagnostics": diagnostics,
        "skipped_footprints": plan.skipped_footprints,
        "undo": if applied {
            Some("Ctrl-Z reverses the whole footprint library update.")
        } else {
            None
        }
    }));
    // As `update_pcb_from_schematic` reports the parts it skips: an apply that
    // left footprints out is partial, and one that left out all it would have
    // refreshed did nothing, so neither reads as a full refresh. A dry run
    // completed its preview; its `skipped_footprints` say what an apply leaves.
    let skipped = plan.skipped_footprints.len();
    let changed = plan.coverage.changed.applied;
    let (status, requested, completed, retry) = if plan.status == PlanStatus::Conflict {
        (
            OutcomeStatus::Failed,
            1,
            0,
            Some(outcome::retry_whole_request()),
        )
    } else {
        match reply {
            Reply::Applied if skipped > 0 => (
                OutcomeStatus::Partial,
                changed + skipped,
                changed,
                Some(outcome::inspect_before_retry()),
            ),
            Reply::Applied => (OutcomeStatus::Complete, changed, changed, None),
            Reply::NothingToApply if skipped > 0 => (
                OutcomeStatus::Failed,
                skipped,
                0,
                Some(outcome::retry_whole_request()),
            ),
            Reply::Preview | Reply::NothingToApply => (OutcomeStatus::Complete, 1, 1, None),
        }
    };
    outcome::attach(
        result,
        outcome::summary(
            status,
            board.display().to_string(),
            "live_editor",
            requested,
            completed,
            requested - completed,
            retry,
        ),
    )
}

pub(super) fn parse_filters(
    args: &serde_json::Value,
) -> std::result::Result<UpdateFilters, ArgumentError> {
    fn parse(
        args: &serde_json::Value,
        field: &str,
    ) -> std::result::Result<Option<BTreeSet<String>>, ArgumentError> {
        let Some(value) = args.get(field) else {
            return Ok(None);
        };
        let values = value.as_array().ok_or_else(|| ArgumentError {
            field: field.to_string(),
            reason: "must be an array of strings when supplied".to_string(),
        })?;
        let parsed = values
            .iter()
            .map(|value| {
                let value = value.as_str().ok_or_else(|| ArgumentError {
                    field: field.to_string(),
                    reason: "must contain only strings".to_string(),
                })?;
                if value.is_empty() {
                    return Err(ArgumentError {
                        field: field.to_string(),
                        reason: "must not contain empty strings".to_string(),
                    });
                }
                Ok(value.to_string())
            })
            .collect::<std::result::Result<BTreeSet<_>, _>>()
            .map(Some)?;
        if field == "library_ids"
            && let Some(invalid) = parsed.as_ref().and_then(|values| {
                values.iter().find(|value| {
                    value.split_once(':').is_none_or(|(nickname, entry)| {
                        nickname.is_empty()
                            || entry.is_empty()
                            || value.contains('/')
                            || value.contains('\\')
                    })
                })
            })
        {
            return Err(ArgumentError {
                field: field.to_string(),
                reason: format!("'{invalid}' must use a non-empty Library:Footprint identifier"),
            });
        }
        Ok(parsed)
    }

    fn flag(args: &serde_json::Value, field: &str) -> std::result::Result<bool, ArgumentError> {
        match args.get(field) {
            None | Some(serde_json::Value::Null) => Ok(false),
            Some(value) => value.as_bool().ok_or_else(|| ArgumentError {
                field: field.to_string(),
                reason: "must be a boolean when supplied".to_string(),
            }),
        }
    }

    Ok(UpdateFilters {
        references: parse(args, "references")?,
        library_ids: parse(args, "library_ids")?,
        resets: Resets {
            sizes_and_styles: flag(args, "reset_text_sizes_and_styles")?,
            positions: flag(args, "reset_text_positions")?,
            content: flag(args, "reset_text_content")?,
            fabrication_attributes: flag(args, "reset_fabrication_attributes")?,
            clearance_overrides: flag(args, "reset_clearance_overrides")?,
        },
    })
}

pub(super) fn plan_updates(
    board_path: &Path,
    footprint_items: &[prost_types::Any],
    stack: CopperStack,
    net_codes: &BTreeMap<String, i32>,
    routed_nets: &BTreeSet<String>,
    filters: &UpdateFilters,
    kicad: &copperpour_ipc::IpcKiCadVersion,
) -> UpdatePlan {
    #[derive(Debug)]
    struct Candidate {
        reference: String,
        library_id: String,
        item: prost_types::Any,
        instance: kiapi::board::types::FootprintInstance,
    }

    let mut coverage = UpdateCoverage::default();
    let mut diagnostics = Vec::new();
    let mut candidates = Vec::new();
    let mut reference_counts = BTreeMap::<String, usize>::new();

    for item in footprint_items {
        let instance = match kiapi::board::types::FootprintInstance::decode(item.value.as_slice()) {
            Ok(instance) => instance,
            Err(error) => {
                diagnostics.push(UpdateDiagnostic {
                    code: "invalid_board_footprint".to_string(),
                    message: format!("KiCad returned an invalid footprint: {error}"),
                    reference: None,
                });
                continue;
            }
        };
        let reference =
            copperpour_ipc::builders::field_text(instance.reference_field.as_ref()).to_string();
        *reference_counts.entry(reference.clone()).or_insert(0) += 1;
        let library_id = instance
            .definition
            .as_ref()
            .and_then(|definition| definition.id.as_ref())
            .map(|id| format!("{}:{}", id.library_nickname, id.entry_name))
            .unwrap_or_default();
        candidates.push(Candidate {
            reference,
            library_id,
            item: item.clone(),
            instance,
        });
    }

    if let Some(references) = filters.references.as_ref() {
        for reference in references {
            match reference_counts.get(reference).copied().unwrap_or(0) {
                0 => diagnostics.push(UpdateDiagnostic {
                    code: "reference_not_found".to_string(),
                    message: format!("footprint reference '{reference}' was not found"),
                    reference: Some(reference.clone()),
                }),
                count if count > 1 => diagnostics.push(UpdateDiagnostic {
                    code: "duplicate_reference".to_string(),
                    message: format!("footprint reference '{reference}' appears {count} times"),
                    reference: Some(reference.clone()),
                }),
                _ => {}
            }
        }
    } else {
        for (reference, count) in &reference_counts {
            if *count > 1 {
                diagnostics.push(UpdateDiagnostic {
                    code: "duplicate_reference".to_string(),
                    message: format!("footprint reference '{reference}' appears {count} times"),
                    reference: Some(reference.clone()),
                });
            }
        }
    }

    candidates.sort_by(|left, right| {
        left.reference
            .cmp(&right.reference)
            .then_with(|| left.library_id.cmp(&right.library_id))
    });
    let selected = candidates
        .into_iter()
        .filter(|candidate| {
            filters
                .references
                .as_ref()
                .is_none_or(|references| references.contains(&candidate.reference))
        })
        .filter(|candidate| {
            filters
                .library_ids
                .as_ref()
                .is_none_or(|ids| ids.contains(&candidate.library_id))
        })
        .collect::<Vec<_>>();

    coverage.skipped_unlinked.planned = selected
        .iter()
        .filter(|candidate| candidate.library_id.is_empty())
        .count();
    coverage.selected.planned = selected
        .iter()
        .filter(|candidate| !candidate.library_id.is_empty())
        .count();
    if filters.references.is_some() {
        for candidate in selected
            .iter()
            .filter(|candidate| candidate.library_id.is_empty())
        {
            diagnostics.push(UpdateDiagnostic {
                code: "unlinked_footprint".to_string(),
                message: format!(
                    "footprint '{}' has no resolvable Library:Footprint identifier",
                    candidate.reference
                ),
                reference: Some(candidate.reference.clone()),
            });
        }
    }

    let mut hasher = Sha256::new();
    // Each earlier planner reported different changes for identical inputs
    // (v2: rotated graphics as KiCad reloads them; v3: a polygon's repeated
    // closing point counts, #1288; v4: custom primitives mirrored on the back
    // and their layer not compared, #1180; v5: child lock flags ignored when
    // comparing library definitions, #1569; v6: custom pads of older files
    // compared at 90° spokes, #1764; v7: rectangle corners compared in either
    // order and texts within KiCad 11's rounding, #1755; v8: `-0` in a 3D
    // model is `0`, #1812; v9: pads and rule areas compared as KiCad rounds
    // them, #1811). A revision from one cannot authorize this one.
    hasher.update(b"footprint-refresh-plan-v9\0");
    hasher.update(serde_json::to_vec(filters).expect("filters serialize"));
    hasher.update(stack.count().to_le_bytes());
    let mut changes = Vec::new();
    let mut prepared_items = Vec::new();
    // A footprint whose library entry can't be resolved, read or parsed, or
    // carries what this KiCad's API can't, is skipped whole and the rest
    // refreshed, as KiCad's Update Footprints from Library does (#1164):
    // `DIALOG_EXCHANGE_FOOTPRINTS::processFootprint`
    // (`pcbnew/dialogs/dialog_exchange_footprints.cpp`, 10.0.9) reports a
    // footprint whose library entry it cannot load and returns, and
    // `processMatchingFootprints` goes on with the others. A refusal of the
    // request, or of an update that would lose board state
    // (`footprint_update_conflict`), stays a conflict.
    let mut skipped_footprints = Vec::new();
    let mut skip = |skipped: UpdateDiagnostic| skipped_footprints.push(skipped);
    for candidate in selected {
        if candidate.library_id.is_empty() {
            continue;
        }
        let Some((nickname, entry)) = candidate.library_id.split_once(':') else {
            skip(UpdateDiagnostic {
                code: "invalid_library_id".to_string(),
                message: format!(
                    "footprint '{}' has malformed library id '{}'",
                    candidate.reference, candidate.library_id
                ),
                reference: Some(candidate.reference),
            });
            continue;
        };
        if nickname.is_empty() || entry.is_empty() {
            skip(UpdateDiagnostic {
                code: "invalid_library_id".to_string(),
                message: format!(
                    "footprint '{}' has malformed library id '{}'",
                    candidate.reference, candidate.library_id
                ),
                reference: Some(candidate.reference),
            });
            continue;
        }

        let library_path = match crate::tools::library::resolve_footprint_path(
            &candidate.library_id,
            board_path.parent(),
        ) {
            Ok(path) => path,
            Err(message) => {
                skip(UpdateDiagnostic {
                    code: "footprint_library_resolution_failed".to_string(),
                    message,
                    reference: Some(candidate.reference),
                });
                continue;
            }
        };
        let source = match std::fs::read_to_string(&library_path) {
            Ok(source) => source,
            Err(error) => {
                skip(UpdateDiagnostic {
                    code: "footprint_library_read_failed".to_string(),
                    message: format!("failed to read {}: {error}", library_path.display()),
                    reference: Some(candidate.reference),
                });
                continue;
            }
        };
        let library = match parse_library_footprint(&candidate.library_id, &source) {
            Ok(library) => library,
            Err(error) => {
                skip(UpdateDiagnostic {
                    code: "unsupported_library_footprint".to_string(),
                    message: format!("{error:#}"),
                    reference: Some(candidate.reference),
                });
                continue;
            }
        };
        // An older KiCad would drop these on apply, which is worse than
        // refusing the footprint as before.
        if let Some(what) = library
            .needs_kicad_10_0_7()
            .filter(|_| !carries_kicad_10_0_7_fields(kicad))
        {
            skip(UpdateDiagnostic {
                code: "unsupported_library_footprint".to_string(),
                message: format!(
                    "footprint '{}' has {what}, which KiCad's API carries only from \
                     KiCad 10.0.7; this KiCad is {}",
                    candidate.library_id, kicad.full_version
                ),
                reference: Some(candidate.reference),
            });
            continue;
        }
        // KiCad 10.0.0 would keep each group as one pad named by all of
        // them, and its readback would not show it (`carries_net_ties`).
        if !library.net_ties.is_empty() && !carries_net_ties(kicad) {
            skip(UpdateDiagnostic {
                code: "unsupported_library_footprint".to_string(),
                message: format!(
                    "footprint '{}' has net-tie pad groups, which KiCad's API carries only from \
                     KiCad 10.0.1; this KiCad is {}",
                    candidate.library_id, kicad.full_version
                ),
                reference: Some(candidate.reference),
            });
            continue;
        }
        let prepared = match build_updated_instance(
            &candidate.instance,
            &library,
            stack,
            net_codes,
            routed_nets,
            filters.resets,
            copperpour_ipc::transform::FootprintZoneFrame::of(kicad),
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                diagnostics.push(UpdateDiagnostic {
                    code: "footprint_update_conflict".to_string(),
                    message: format!("{error:#}"),
                    reference: Some(candidate.reference),
                });
                continue;
            }
        };

        hasher.update(candidate.item.type_url.as_bytes());
        hasher.update(&candidate.item.value);
        hasher.update(candidate.library_id.as_bytes());
        hasher.update(source.as_bytes());
        if prepared.changed_domains.is_empty() {
            coverage.unchanged.planned += 1;
        } else {
            coverage.changed.planned += 1;
            changes.push(PlannedUpdate {
                reference: candidate.reference,
                library_id: candidate.library_id,
                kiid: candidate
                    .instance
                    .id
                    .as_ref()
                    .map(|id| id.value.clone())
                    .unwrap_or_default(),
                changed_domains: prepared.changed_domains,
                verify_reloaded_graphics: prepared.verify_reloaded_graphics,
                preserved: prepared.preserved,
                text_effects: prepared.text_effects,
                net_ties: library.net_ties.clone(),
                before: candidate.instance,
                expected_pads: prepared.expected_pads,
                expected_rule_areas: prepared.expected_rule_areas,
                old_nets: prepared.old_nets,
                sends_open_polygon: prepared.sends_open_polygon,
            });
            prepared_items.push(prepared.item);
        }
    }

    for skipped in &skipped_footprints {
        hash_skipped(&mut hasher, skipped);
    }
    coverage.skipped_footprint.planned = skipped_footprints.len();
    if !diagnostics.is_empty() {
        coverage.conflicts.planned = diagnostics.len();
        changes.clear();
        prepared_items.clear();
        coverage.changed.planned = 0;
        return UpdatePlan {
            status: PlanStatus::Conflict,
            plan_revision: encode_hex(&hasher.finalize()),
            coverage,
            changes,
            diagnostics,
            skipped_footprints,
            prepared_items,
        };
    }

    let status = if changes.is_empty() {
        PlanStatus::Noop
    } else {
        PlanStatus::Ready
    };
    UpdatePlan {
        status,
        plan_revision: encode_hex(&hasher.finalize()),
        coverage,
        changes,
        diagnostics,
        skipped_footprints,
        prepared_items,
    }
}
