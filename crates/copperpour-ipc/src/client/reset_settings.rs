//! What an update resets because KiCad before 10.0.7 does not carry it (#2149).
//!
//! `UpdateItems` replaces the whole item. Before 10.0.7 KiCad's messages have
//! no field for a via's `free` flag or a pad's teardrop settings, so both come
//! back as KiCad's defaults. Only the board text shows them there. Refusing
//! would stop ordinary edits, so the call goes through and names what it reset.

use super::*;
use crate::proto::kiapi::board::types as board;
use crate::proto::kiapi::common::types as common;
use std::collections::BTreeMap;

const PAD: &str = "kiapi.board.types.Pad";
const VIA: &str = "kiapi.board.types.Via";
const FOOTPRINT: &str = "kiapi.board.types.FootprintInstance";

/// Most vias, pads or unchecked items one sentence names, because a board can
/// have hundreds of each.
const MOST_NAMED: usize = 50;

/// The settings one tool call reset, or that its dry run says it would.
#[derive(Debug, Clone, Default)]
pub struct ResetSettings {
    free_vias: BTreeSet<String>,
    /// Pad numbers by footprint reference.
    pads: BTreeMap<String, BTreeSet<String>>,
    /// Tracks, arcs and vias whose copies came without a setting.
    copied: BTreeSet<String>,
    /// Vias and footprints that could not be checked.
    unchecked: BTreeSet<String>,
}

/// The UUIDs of the vias and footprints in `items` without teardrop settings,
/// the footprints with their references. KiCad sends those settings with every
/// via and pad from 10.0.7 on, so there only a pad built from a library lacks
/// them.
fn without_teardrops(items: &[prost_types::Any]) -> (BTreeSet<String>, BTreeMap<String, String>) {
    let (mut vias, mut footprints) = (BTreeSet::new(), BTreeMap::new());
    for item in items {
        if let Some(via) = decode_as::<board::Via>(item, VIA) {
            if via.teardrop.is_none() {
                vias.insert(kiid_value(via.id));
            }
        } else if let Some(footprint) = decode_as::<board::FootprintInstance>(item, FOOTPRINT)
            && footprint.definition.iter().any(|definition| {
                definition
                    .items
                    .iter()
                    .filter_map(|item| decode_as::<board::Pad>(item, PAD))
                    .any(|pad| pad.teardrop.is_none())
            })
        {
            let reference = crate::builders::footprint_reference(&footprint).to_string();
            footprints.insert(kiid_value(footprint.id), reference);
        }
    }
    (vias, footprints)
}

/// Whether an update with `items` resets the settings [`ResetSettings`] names,
/// where an item has them.
pub fn update_resets_settings(items: &[prost_types::Any]) -> bool {
    let (vias, footprints) = without_teardrops(items);
    !vias.is_empty() || !footprints.is_empty()
}

/// A placed footprint as an update that takes its pads from the library sends
/// it, for [`KiCadIpcClient::note_settings_reset_in`]: without their teardrop
/// settings, on any KiCad.
pub fn with_library_pads(footprint: &prost_types::Any) -> prost_types::Any {
    let Some(mut sent) = decode_as::<board::FootprintInstance>(footprint, FOOTPRINT) else {
        return footprint.clone();
    };
    let pad = crate::builders::pack_any(&board::Pad::default(), PAD);
    sent.definition.get_or_insert_default().items = vec![pad];
    crate::builders::pack_any(&sent, FOOTPRINT)
}

impl ResetSettings {
    /// What an update with `items` resets, as KiCad's board text shows it.
    fn of(board_text: Option<&str>, items: &[prost_types::Any]) -> Self {
        let (vias, footprints) = without_teardrops(items);
        let Some(board) = board_text
            .and_then(|text| copperpour_sexp::parse_sexp(text).ok())
            .filter(|board| board.head() == Some("kicad_pcb"))
        else {
            let vias = vias.iter().map(|id| format!("via {id}"));
            return Self {
                unchecked: vias.chain(footprints.into_values()).collect(),
                ..Self::default()
            };
        };
        let mut reset = Self::default();
        for via in board.find_all("via") {
            if let Some(id) = via.find_str("uuid").filter(|id| vias.contains(*id))
                && via.find_str("free") == Some("yes")
            {
                reset.free_vias.insert(id.to_string());
            }
        }
        for footprint in board.find_all("footprint") {
            let Some(reference) = footprint.find_str("uuid").and_then(|id| footprints.get(id))
            else {
                continue;
            };
            for pad in footprint.find_all("pad") {
                if pad.find("teardrops").is_some() {
                    let number = pad.get(1).and_then(|number| number.as_str());
                    reset
                        .pads
                        .entry(reference.clone())
                        .or_default()
                        .insert(number.unwrap_or_default().to_string());
                }
            }
        }
        reset
    }

    pub fn merge(&mut self, other: Self) {
        self.free_vias.extend(other.free_vias);
        for (reference, pads) in other.pads {
            self.pads.entry(reference).or_default().extend(pads);
        }
        self.copied.extend(other.copied);
        self.unchecked.extend(other.unchecked);
    }

    /// What the caller is told, one sentence per setting. It reads the same
    /// for a dry run and an apply.
    pub fn notes(&self) -> Vec<String> {
        let first = |names: &BTreeSet<String>, most: usize| {
            names
                .iter()
                .take(most)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        };
        let rest = |total: usize| match total.saturating_sub(MOST_NAMED) {
            0 => String::new(),
            more => format!(" and {more} more ({total} in all)"),
        };
        let list = |names| first(names, MOST_NAMED) + &rest(names.len());
        let mut notes = Vec::new();
        if !self.free_vias.is_empty() {
            notes.push(format!(
                "the free setting of via(s) {}: KiCad's API does not carry it before 10.0.7, so \
                 this write turns it off, and KiCad may then change the via's net to that of \
                 copper it touches. To restore it, undo in KiCad or clear 'Automatically update \
                 via nets' in the via's properties",
                list(&self.free_vias)
            ));
        }
        if !self.pads.is_empty() {
            let (mut pads, mut total) = (Vec::new(), 0);
            for (reference, numbers) in &self.pads {
                if total < MOST_NAMED {
                    let numbers = first(numbers, MOST_NAMED - total);
                    pads.push(format!("{reference} ({numbers})"));
                }
                total += numbers.len();
            }
            notes.push(format!(
                "the teardrop settings of pad(s) {}{}: this write resets them to KiCad's defaults, \
                 which usually removes the pads' teardrop copper. KiCad's API carries them only \
                 from 10.0.7 on. To restore them, undo in KiCad or set them again there",
                pads.join(", "),
                rest(total)
            ));
        }
        if !self.copied.is_empty() {
            notes.push(format!(
                "the solder mask opening of a track or arc, or the free or teardrop settings of a \
                 via, on the copies of {}: KiCad's API carries them only from 10.0.7 on, so the \
                 copies have KiCad's defaults. Set them on the copies in KiCad",
                list(&self.copied)
            ));
        }
        if !self.unchecked.is_empty() {
            notes.push(format!(
                "the free or pad teardrop settings of {} could not be checked, because KiCad's \
                 board text could not be read; this write resets any that differ from KiCad's \
                 defaults",
                list(&self.unchecked)
            ));
        }
        notes
    }
}

impl KiCadIpcClient {
    /// What this client reset so far.
    pub(super) fn settings_reset(&self) -> std::sync::MutexGuard<'_, ResetSettings> {
        self.settings_reset
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Note what an update with `items` would reset, for a dry run.
    /// [`Self::update_items_in`] notes it for the update itself.
    pub fn note_settings_reset_in(
        &self,
        document: &common::DocumentSpecifier,
        items: &[prost_types::Any],
    ) {
        let reset = self.settings_reset_in(document, items);
        self.settings_reset().merge(reset);
    }

    /// The board text is read only when an item lacks teardrop settings.
    pub(super) fn settings_reset_in(
        &self,
        document: &common::DocumentSpecifier,
        items: &[prost_types::Any],
    ) -> ResetSettings {
        if !update_resets_settings(items) {
            return ResetSettings::default();
        }
        let text = self.save_document_to_string_in(document.clone()).ok();
        ResetSettings::of(text.as_deref(), items)
    }

    /// Which of the tracks, arcs and vias `sources` on `board_text` have a
    /// setting that copies made from KiCad's messages of them come without.
    pub fn settings_not_copied(
        &self,
        board_text: &str,
        sources: &[String],
    ) -> Result<ResetSettings> {
        if supports_teardrop_settings(&self.get_kicad_version()?) {
            return Ok(ResetSettings::default());
        }
        let board = copperpour_sexp::parse_sexp(board_text)?;
        let vias = board
            .find_all("via")
            .into_iter()
            .filter(|via| via.find_str("free") == Some("yes") || via.find("teardrops").is_some());
        // A track with a mask opening has `layers`, its copper and its mask.
        let lines = ["segment", "arc"]
            .into_iter()
            .flat_map(|tag| board.find_all(tag))
            .filter(|line| line.find("layers").is_some());
        let copied = vias
            .chain(lines)
            .filter_map(|item| item.find_str("uuid"))
            .filter(|id| sources.iter().any(|source| source == id))
            .map(str::to_string)
            .collect();
        Ok(ResetSettings {
            copied,
            ..Default::default()
        })
    }

    /// Note settings lost by a write that went through.
    pub fn note_settings_lost(&self, lost: ResetSettings) {
        self.settings_reset().merge(lost);
    }

    /// Everything noted so far, for the tool's reply.
    pub fn take_settings_reset(&self) -> ResetSettings {
        std::mem::take(&mut *self.settings_reset())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_names_at_most_fifty_and_counts_the_rest() {
        let names = |count| (1..=count).map(|n| format!("n{n:03}")).collect();
        let pads = [("R1", 30), ("U1", 40), ("U2", 9)];
        let notes = ResetSettings {
            free_vias: names(679),
            pads: pads.map(|(r, count)| (r.to_string(), names(count))).into(),
            unchecked: names(50),
            ..Default::default()
        }
        .notes();
        assert!(notes[0].contains("n049, n050 and 629 more (679 in all): "));
        assert!(notes[1].contains("n030), U1 (n001, "), "{}", notes[1]);
        assert!(notes[1].contains("n019, n020) and 29 more (79 in all): "));
        assert!(notes[2].contains("n049, n050 could not be checked"));
    }
}
