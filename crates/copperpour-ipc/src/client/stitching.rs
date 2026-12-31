//! The vias a KiCad 11 stitching or guard area generated (#1897). A via does
//! not say so itself: only its area lists it, as the board text shows.

use super::teardrops::unread;
use super::{KiCadIpcClient, PreflightRefusal};
use crate::proto::kiapi::common::types::DocumentSpecifier;
use anyhow::Result;
use copperpour_sexp::SexpNode;
use std::collections::{BTreeMap, BTreeSet};

/// The `(generated …)` blocks of a parsed board that are stitching or guard
/// areas. Tuning patterns and via stacks are generated blocks too.
pub fn via_stitching_areas(board: &SexpNode) -> Vec<&SexpNode> {
    let mut areas = board.find_all("generated");
    areas.retain(|block| block.find_str("type") == Some("via_stitch"));
    areas
}

/// The UUIDs of the vias `area` generated.
pub fn stitching_area_vias(area: &SexpNode) -> Vec<&str> {
    area.find("members")
        .and_then(SexpNode::children)
        .map(|members| members[1..].iter().filter_map(SexpNode::as_str).collect())
        .unwrap_or_default()
}

/// The generated vias of a board, each with its area's UUID.
pub fn generated_vias(board_text: &str) -> Result<BTreeMap<String, String>> {
    if !board_text.contains("via_stitch") {
        return Ok(BTreeMap::new());
    }
    let board = copperpour_sexp::parse_sexp(board_text).map_err(|error| {
        PreflightRefusal::check_failed(format!(
            "KiCad's board text cannot be read for the vias of its stitching areas: {error}"
        ))
    })?;
    Ok(via_stitching_areas(&board)
        .into_iter()
        .flat_map(|area| {
            let id = area.find_str("uuid").unwrap_or_default();
            stitching_area_vias(area)
                .into_iter()
                .map(move |via| (via.to_string(), id.to_string()))
        })
        .collect())
}

/// Refuse a change to those of `ids` that a stitching area generated. KiCad
/// 11.0.0-rc1 takes the change, but its next refill of all zones generates the
/// area again: a deleted via comes back, a re-netted one is replaced or goes,
/// and a moved one shifts the whole grid (`PCB_VIA_STITCH::Update`,
/// `pcbnew/generators/pcb_via_stitch.cpp:342-590`).
pub fn refuse_generated_vias<'a>(
    board_text: &str,
    ids: impl IntoIterator<Item = &'a String>,
) -> Result<()> {
    let generated = generated_vias(board_text)?;
    let (vias, areas): (Vec<&str>, BTreeSet<&str>) = ids
        .into_iter()
        .filter_map(|id| generated.get_key_value(id))
        .map(|(via, area)| (via.as_str(), area.as_str()))
        .unzip();
    if vias.is_empty() {
        return Ok(());
    }
    Err(PreflightRefusal::check_failed(format!(
        "{} via(s) belong to stitching area(s) {}: {}. KiCad's next refill of all zones generates \
         the area again, which would undo this change or shift the area's whole grid. Leave them \
         out, or change or delete the area in KiCad",
        vias.len(),
        areas.into_iter().collect::<Vec<_>>().join(", "),
        vias.join(", "),
    ))
    .into())
}

impl KiCadIpcClient {
    /// [`refuse_generated_vias`] for a caller that has not read the board text.
    /// Only KiCad 11 has stitching areas, so older ones are not asked for it.
    pub fn check_generated_vias_in(
        &self,
        document: &DocumentSpecifier,
        ids: &[String],
    ) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let text = self.get_kicad_version().and_then(|version| {
            if version.major < 11 {
                return Ok(String::new());
            }
            self.save_document_to_string_in(document.clone())
        });
        let what = "whether a stitching area generated the via(s)";
        refuse_generated_vias(&text.map_err(|error| unread(what, &error))?, ids)
    }
}
