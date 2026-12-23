//! A pad's own copper clearance and thermal relief settings, as KiCad writes
//! and reads them (the pad cases of `PCB_IO_KICAD_SEXPR` and its parser).
//! Checked against KiCad 10.0.9: `pad_clearance_thermal_kicad10.README.md`.

use super::footprint_ops::set_pad_child;
use crate::tools::library_footprint::{
    CUSTOM_PAD_DEFAULTS_TO_90, PadZoneSettings, custom_pad_defaults_to_90,
    default_thermal_spoke_angle,
};
use crate::tools::solder_margins::{self, Refusal, Setting, ZERO_IS_INHERITED};
use copperpour_ipc::proto::kiapi::board::types::PadStackShape;
use copperpour_sexp::writer::{apply_edits, find_direct_child_blocks};
use copperpour_sexp::{SexpEdit, SexpNode, parse_sexp};
use serde_json::json;
use std::collections::BTreeMap;

const ANGLE: &str = "thermal_bridge_angle";

/// Write the spoke angle in `zones`, from
/// [`pad_zones`](crate::tools::library_footprint::pad_zones), on each pad of
/// `footprint` that has one there: the pad's own, or the 90° an older file
/// gives its custom pads, which KiCad doesn't give them in a newer board.
pub fn state_spoke_angles(footprint: String, zones: &[PadZoneSettings]) -> String {
    let edits = find_direct_child_blocks(&footprint, "footprint")
        .into_iter()
        .filter(|&(start, end)| {
            parse_sexp(&footprint[start..end]).is_ok_and(|child| child.head() == Some("pad"))
        })
        .zip(zones)
        .filter_map(|((start, end), zone)| {
            let child = format!("({ANGLE} {})", zone.spoke_angle?);
            let pad = set_pad_child(footprint[start..end].to_string(), ANGLE, Some(child));
            Some(SexpEdit::replace(start, end, pad))
        })
        .collect();
    apply_edits(footprint, edits)
}

/// The settings that are lengths and can be inherited.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum PadLength {
    Clearance,
    ThermalBridgeWidth,
    ThermalGap,
}

impl PadLength {
    const ALL: [Self; 3] = [Self::Clearance, Self::ThermalBridgeWidth, Self::ThermalGap];

    /// The argument name, which is also KiCad's token.
    fn name(self) -> &'static str {
        self.tokens()[0]
    }

    /// The tokens KiCad reads as this setting, the one it writes first.
    fn tokens(self) -> &'static [&'static str] {
        match self {
            Self::Clearance => &["clearance"],
            Self::ThermalBridgeWidth => &["thermal_bridge_width", "thermal_width"],
            Self::ThermalGap => &["thermal_gap"],
        }
    }

    /// Whether KiCad reads 0 as "inherited" in a file of this version. It
    /// does so for the clearance only; a thermal setting of 0 is kept.
    fn zero_is_inherited(self, file_version: u32) -> bool {
        self == Self::Clearance && file_version <= ZERO_IS_INHERITED
    }

    pub(super) fn schema(self) -> serde_json::Value {
        let description = match self {
            Self::Clearance => format!(
                "The pad's own copper clearance in mm (optional; omit it to leave it as it is). \
                 0 is an override like any other value; 'inherited' removes the override, so the \
                 footprint's value or the board's rules apply. A file older than format \
                 {ZERO_IS_INHERITED} cannot hold an override of 0, since KiCad reads 0 there as \
                 inherited."
            ),
            Self::ThermalBridgeWidth => "Width in mm of the spokes that join this pad to a zone \
                 through thermal reliefs (optional; omit it to leave it as it is). 'inherited' \
                 removes the override, so the zone's value applies."
                .to_string(),
            Self::ThermalGap => "Gap in mm between this pad and a zone that joins it through \
                 thermal reliefs (optional; omit it to leave it as it is). 'inherited' removes \
                 the override, so the zone's value applies."
                .to_string(),
        };
        json!({
            "description": description,
            "oneOf": [
                {"type": "number", "minimum": 0},
                {"type": "string", "enum": ["inherited"]}
            ]
        })
    }

    fn setting(value: &serde_json::Value) -> Result<Setting, String> {
        Setting::parse(value, |mm| {
            if mm < 0.0 {
                return Err("must not be negative".to_string());
            }
            solder_margins::length(mm)
        })
    }

    fn read(self, pad: &SexpNode, file_version: u32) -> serde_json::Value {
        solder_margins::read_length(pad, self.tokens(), self.zero_is_inherited(file_version))
    }
}

pub(super) fn angle_schema() -> serde_json::Value {
    let description = format!(
        "Angle in degrees of this pad's thermal relief spokes, rounded to 0.0001 (optional; omit \
         it to leave it as it is). It is not inherited: KiCad's default is 45 for a circle pad, \
         or for a custom pad with a circle anchor in a file newer than format \
         {CUSTOM_PAD_DEFAULTS_TO_90}, and 90 for any other, and the file holds the angle only \
         when it differs from that."
    );
    json!({
        "type": "number",
        "minimum": 0,
        "maximum": 360,
        "description": description
    })
}

/// The settings a call changes; omitted ones are left alone.
pub(super) struct PadCopperRequest {
    lengths: Vec<(PadLength, Setting)>,
    angle: Option<f64>,
}

impl PadCopperRequest {
    pub(super) fn from_args(args: &serde_json::Value) -> Result<Self, Refusal> {
        let mut lengths = Vec::new();
        for length in PadLength::ALL {
            if let Some(value) = args.get(length.name()) {
                let setting = PadLength::setting(value).map_err(|reason| Refusal {
                    field: length.name(),
                    reason,
                })?;
                lengths.push((length, setting));
            }
        }
        let angle = match args.get(ANGLE).map(|value| value.as_f64()) {
            None => None,
            // Four decimals keep KiCad's `%.10g` out of exponent notation.
            Some(Some(angle)) if (0.0..=360.0).contains(&angle) => {
                Some((angle.abs() * 1e4).round() / 1e4)
            }
            Some(_) => {
                return Err(Refusal {
                    field: ANGLE,
                    reason: "must be a number of degrees from 0 to 360".to_string(),
                });
            }
        };
        Ok(Self { lengths, angle })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.lengths.is_empty() && self.angle.is_none()
    }

    /// Refuse a clearance of 0 in a file KiCad reads it in as "inherited".
    pub(super) fn refuse_zero_in_older_file(&self, file_version: u32) -> Result<(), Refusal> {
        match self
            .lengths
            .iter()
            .find(|(length, setting)| length.zero_is_inherited(file_version) && setting.is_zero())
        {
            Some((length, _)) => Err(solder_margins::older_file_zero(length.name(), file_version)),
            None => Ok(()),
        }
    }

    /// Write the settings into a pad block. Its shape must be final: the
    /// angle KiCad leaves out depends on it.
    pub(super) fn apply(&self, mut pad_block: String, file_version: u32) -> anyhow::Result<String> {
        for (length, setting) in &self.lengths {
            for legacy in &length.tokens()[1..] {
                pad_block = set_pad_child(pad_block, legacy, None);
            }
            pad_block = set_pad_child(pad_block, length.name(), setting.child(length.name()));
        }
        if let Some(angle) = self.angle {
            let default = default_spoke_angle(&parse_sexp(&pad_block)?, file_version);
            let child = (angle != default).then(|| format!("({ANGLE} {angle})"));
            pad_block = set_pad_child(pad_block, ANGLE, child);
        }
        Ok(pad_block)
    }

    /// Add what each setting was and is on one pad, both read as KiCad does.
    pub(super) fn observe(
        &self,
        previous: &SexpNode,
        current: &SexpNode,
        file_version: u32,
        observed: &mut PadCopperObserved,
    ) {
        let mut add = |name, previous, current| {
            let pair = json!({ "previous": previous, "current": current });
            observed.entry(name).or_default().push(pair);
        };
        for (length, _) in &self.lengths {
            let read = |pad| length.read(pad, file_version);
            add(length.name(), read(previous), read(current));
        }
        if self.angle.is_some() {
            let read = |pad| spoke_angle(pad, file_version);
            add(ANGLE, read(previous), read(current));
        }
    }
}

/// Each changed setting's `{previous, current}` pairs, one per pad.
pub(super) type PadCopperObserved = BTreeMap<&'static str, Vec<serde_json::Value>>;

/// The spoke angle KiCad gives a pad that names none in a file of this version.
fn default_spoke_angle(pad: &SexpNode, file_version: u32) -> f64 {
    let shape = match pad.get(3).and_then(SexpNode::as_str) {
        Some("circle") => PadStackShape::PssCircle,
        Some("custom") if !custom_pad_defaults_to_90(pad, file_version) => PadStackShape::PssCustom,
        // KiCad treats every other pad alike here, older custom pads included.
        _ => PadStackShape::PssRectangle,
    };
    // A custom pad without `options` has a circle anchor.
    let anchor = match pad
        .find("options")
        .and_then(|options| options.find_str("anchor"))
    {
        Some("rect") => PadStackShape::PssRectangle,
        _ => PadStackShape::PssCircle,
    };
    default_thermal_spoke_angle(shape as i32, anchor as i32)
}

fn spoke_angle(pad: &SexpNode, file_version: u32) -> serde_json::Value {
    let angle = solder_margins::last_number(pad, &[ANGLE]);
    json!(angle.unwrap_or_else(|| default_spoke_angle(pad, file_version)))
}
