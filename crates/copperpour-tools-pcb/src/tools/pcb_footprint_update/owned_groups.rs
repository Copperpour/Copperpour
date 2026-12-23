use crate::mcp::protocol::CallToolResult;
use anyhow::Result;
use copperpour_ipc::proto::kiapi;
use copperpour_sexp::SexpNode;
use std::collections::{BTreeMap, BTreeSet};

/// A footprint a live edit would strip of its own groups or of a zone's lock,
/// and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OwnedGroupReason {
    /// The footprint's reference; `None` when the board text could not tell
    /// which footprints own groups or locked zones.
    pub(crate) reference: Option<String>,
    pub(crate) reason: String,
}

/// Each footprint among `references` that owns a group (#701) or a locked
/// zone (#1792), read from KiCad's own serialization of the live board.
///
/// Every tool that changes a placed footprint on a live board sends the whole
/// footprint back with `UpdateItems`, and KiCad 10.0.8 rebuilds it from that
/// message: `FOOTPRINT::Deserialize` clears its groups and
/// `FOOTPRINT::Serialize` never writes them, so the edit drops every group the
/// footprint owns. It also clears its zones and makes each anew from the
/// message (`pcbnew/footprint.cpp:633,674-677`), and `ZONE::Serialize` and
/// `ZONE::Deserialize` neither write nor read the message's `locked`
/// (`pcbnew/zone.cpp:249-358,361-471`), so each locked zone comes back
/// unlocked. No item read lists either, so this reads the board once.
///
/// `references` are the footprints the tool edits, `None` for every footprint
/// on the board. A reference no footprint carries is left to the tool, which
/// reports it as missing. `action` is what the user can do in KiCad's PCB
/// editor instead, such as `move`: "… move R1 in KiCad's PCB editor instead".
pub(crate) fn owned_group_reasons(
    client: &copperpour_ipc::KiCadIpcClient,
    document: &kiapi::common::types::DocumentSpecifier,
    action: &str,
    references: Option<&[&str]>,
) -> Result<Vec<OwnedGroupReason>> {
    if references.is_some_and(<[&str]>::is_empty) {
        return Ok(Vec::new());
    }
    let board_text = client.save_document_to_string_in(document.clone())?;
    Ok(owned_group_reasons_in(&board_text, action, references))
}

/// [`owned_group_reasons`] as the refusal of a tool that edits footprints in
/// one step: `plan_blocked` for `tool`, naming every footprint that owns a
/// group or a locked zone, before anything is written. `None` when no target
/// owns one.
pub(crate) fn refuse_owned_groups(
    client: &copperpour_ipc::KiCadIpcClient,
    document: &kiapi::common::types::DocumentSpecifier,
    tool: &str,
    action: &str,
    references: Option<&[&str]>,
) -> Result<Option<CallToolResult>> {
    let found = owned_group_reasons(client, document, action, references)?;
    Ok(owned_groups_refusal(tool, found))
}

pub(super) fn owned_groups_refusal(
    tool: &str,
    found: Vec<OwnedGroupReason>,
) -> Option<CallToolResult> {
    if found.is_empty() {
        return None;
    }
    let reasons: Vec<String> = found.into_iter().map(|found| found.reason).collect();
    Some(CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::PlanBlocked {
            operation: tool.to_string(),
            reasons: reasons.clone(),
        },
        format!(
            "{tool} refused: {}. Nothing was written.",
            reasons.join("; ")
        ),
    ))
}

/// The reasons of [`owned_group_reasons`] in `board_text`, by reference, in
/// the order asked, or in reference order for every footprint. A reference
/// several footprints carry owns what they all own.
pub(super) fn owned_group_reasons_in(
    board_text: &str,
    action: &str,
    references: Option<&[&str]>,
) -> Vec<OwnedGroupReason> {
    let owned = match owned_by_reference(board_text) {
        Ok(owned) => owned,
        Err(error) => {
            let targets = references.map_or("the footprints".to_string(), |references| {
                references.join(", ")
            });
            return vec![OwnedGroupReason {
                reference: None,
                reason: unknown_owned_groups_reason(&targets, &error),
            }];
        }
    };
    let every: Vec<&str>;
    let references = match references {
        Some(references) => references,
        None => {
            every = owned.keys().map(String::as_str).collect();
            &every
        }
    };
    let mut seen = BTreeSet::new();
    references
        .iter()
        .filter(|reference| seen.insert(**reference))
        .flat_map(|reference| {
            let owned = owned.get(*reference).copied().unwrap_or_default();
            owned
                .reasons(reference, action)
                .into_iter()
                .map(|reason| OwnedGroupReason {
                    reference: Some(reference.to_string()),
                    reason,
                })
        })
        .collect()
}

/// [`owned_group_reasons`] for footprints named by KIID, in `board_text`
/// (KiCad's serialization of the live board, read once by the caller):
/// `targets` are `(reference, kiid)` pairs in the order to report, and a
/// footprint is named only when it owns a group or a locked zone itself, not
/// when another footprint with its reference does (#1663). A KIID the text
/// does not hold owns nothing to drop: KiCad cannot resolve it either
/// (`BOARD::ResolveItem`), so its update changes nothing, and the repair's
/// read-back reports it. Each reason comes with the footprint's KIID, `None`
/// when the board text could not tell which footprints own groups or locked
/// zones.
pub(crate) fn owned_group_reasons_by_kiid_in(
    board_text: &str,
    action: &str,
    targets: &[(&str, &str)],
) -> Vec<(Option<String>, OwnedGroupReason)> {
    if targets.is_empty() {
        return Vec::new();
    }
    let owned = match owned_by_kiid(board_text) {
        Ok(owned) => owned,
        Err(error) => {
            let mut references: Vec<&str> = Vec::new();
            for (reference, _) in targets {
                if !references.contains(reference) {
                    references.push(reference);
                }
            }
            return vec![(
                None,
                OwnedGroupReason {
                    reference: None,
                    reason: unknown_owned_groups_reason(&references.join(", "), &error),
                },
            )];
        }
    };
    targets
        .iter()
        .flat_map(|(reference, kiid)| {
            let owned = owned.get(*kiid).copied().unwrap_or_default();
            owned.reasons(reference, action).into_iter().map(|reason| {
                (
                    Some((*kiid).to_string()),
                    OwnedGroupReason {
                        reference: Some((*reference).to_string()),
                        reason,
                    },
                )
            })
        })
        .collect()
}

/// What a footprint owns that a live edit would lose.
#[derive(Debug, Clone, Copy, Default)]
struct Owned {
    groups: usize,
    /// Its zones written `(locked yes)`, as KiCad writes a locked zone of a
    /// footprint (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr.cpp`,
    /// lines 1458-1460 and 2878-2879).
    locked_zones: usize,
}

impl Owned {
    fn reasons(self, reference: &str, action: &str) -> Vec<String> {
        let counted = |count: usize, noun: &str| match count {
            1 => format!("1 {noun}"),
            n => format!("{n} {noun}s"),
        };
        let mut reasons = Vec::new();
        if self.groups > 0 {
            reasons.push(format!(
                "{reference} owns {}, which KiCad drops when its API updates a footprint; \
                 {action} {reference} in KiCad's PCB editor instead",
                counted(self.groups, "group")
            ));
        }
        if self.locked_zones > 0 {
            reasons.push(format!(
                "{reference} owns {}, which KiCad unlocks when its API updates a footprint; \
                 {action} {reference} in KiCad's PCB editor instead",
                counted(self.locked_zones, "locked zone")
            ));
        }
        reasons
    }
}

fn unknown_owned_groups_reason(targets: &str, error: &anyhow::Error) -> String {
    format!(
        "could not determine whether {targets} own groups, which KiCad drops when its API \
         updates a footprint, or locked zones, which it unlocks: {error}"
    )
}

/// What each footprint owns in `board`, by its KIID (the footprint's `uuid`).
fn owned_in(board: &SexpNode) -> Result<BTreeMap<&str, Owned>> {
    let groups = copperpour_sexp::board::footprint_owned_group_counts(board)?;
    let mut owned = BTreeMap::new();
    for footprint in copperpour_sexp::board::footprints(board) {
        let Some(kiid) = footprint.find_str("uuid") else {
            continue;
        };
        let zones = footprint.find_all("zone").into_iter();
        let locked_zones = zones
            .filter(|zone| zone.find_str("locked") == Some("yes"))
            .count();
        let groups = groups.get(kiid).copied().unwrap_or_default();
        owned.insert(
            kiid,
            Owned {
                groups,
                locked_zones,
            },
        );
    }
    Ok(owned)
}

/// What each footprint owns in `board_text`, by its KIID.
fn owned_by_kiid(board_text: &str) -> Result<BTreeMap<String, Owned>> {
    let board = copperpour_sexp::parse_sexp(board_text)?;
    Ok(owned_in(&board)?
        .into_iter()
        .map(|(kiid, owned)| (kiid.to_string(), owned))
        .collect())
}

/// What each reference's footprints own in `board_text`.
fn owned_by_reference(board_text: &str) -> Result<BTreeMap<String, Owned>> {
    let board = copperpour_sexp::parse_sexp(board_text)?;
    let by_kiid = owned_in(&board)?;
    let mut owned = BTreeMap::<String, Owned>::new();
    for footprint in copperpour_sexp::board::footprints(&board) {
        let Some(reference) = copperpour_sexp::board::footprint_reference(footprint) else {
            continue;
        };
        let found = footprint
            .find_str("uuid")
            .and_then(|id| by_kiid.get(id))
            .copied()
            .unwrap_or_default();
        let entry: &mut Owned = owned.entry(reference).or_default();
        entry.groups += found.groups;
        entry.locked_zones += found.locked_zones;
    }
    Ok(owned)
}
