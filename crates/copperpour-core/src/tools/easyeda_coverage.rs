use std::collections::BTreeMap;

use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Omission {
    UnsupportedRecord,
    UnsupportedGeometry,
    UnmappableLayer,
    MalformedRecord,
}

impl Omission {
    fn code(self) -> &'static str {
        match self {
            Self::UnsupportedRecord => "unsupported_record",
            Self::UnsupportedGeometry => "unsupported_geometry",
            Self::UnmappableLayer => "unmappable_layer",
            Self::MalformedRecord => "malformed_record",
        }
    }
}

/// Each source record starts out unsupported. The converters record an
/// outcome at the point where they decide what to do with that record.
pub(super) struct Coverage {
    omitted: Vec<Option<Omission>>,
}

impl Coverage {
    pub(super) fn new(shapes: &[Value]) -> Self {
        Self {
            omitted: shapes
                .iter()
                .map(|record| {
                    let reason = match record.as_str().and_then(|s| s.split('~').next()) {
                        Some("SVGNODE") => return None, // Reported by the optional 3D import.
                        Some(tag) if !tag.is_empty() => Omission::UnsupportedRecord,
                        _ => Omission::MalformedRecord,
                    };
                    Some(reason)
                })
                .collect(),
        }
    }

    pub(super) fn omit(&mut self, index: usize, reason: Omission) {
        self.omitted[index] = Some(reason);
    }

    pub(super) fn convert(&mut self, index: usize) {
        self.omitted[index] = None;
    }

    #[cfg(test)]
    pub(super) fn omission(&self, index: usize) -> Option<Omission> {
        self.omitted[index]
    }

    fn omissions(&self, shapes: &[Value], layers: &Value) -> Vec<Value> {
        let names: BTreeMap<_, _> = layers
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|row| row.split_once('~'))
            .filter_map(|(id, row)| {
                let name = row.split('~').next()?;
                (!id.is_empty() && !name.is_empty()).then_some((id, name))
            })
            .collect();

        let mut counts = BTreeMap::new();
        for (record, &reason) in shapes.iter().zip(&self.omitted) {
            let Some(reason) = reason else {
                continue;
            };
            let fields: Vec<_> = record.as_str().unwrap_or("").split('~').collect();
            let kind = fields[0];
            let layer = record_layer(kind, &fields);
            let kind = if kind.is_empty() { "unknown" } else { kind };
            let purpose = record_purpose(kind, layer, &fields);
            *counts
                .entry((kind, layer, reason, purpose))
                .or_insert(0_usize) += 1;
        }

        counts
            .into_iter()
            .map(|((kind, layer, reason, purpose), count)| {
                json!({
                    "record_type": kind,
                    "source_layer_id": layer,
                    "source_layer_name": layer.and_then(|id| names.get(id).copied()),
                    "count": count,
                    "reason": reason.code(),
                    "purpose": purpose
                })
            })
            .collect()
    }

    pub(super) fn report(
        &self,
        shapes: &[Value],
        layers: &Value,
        verified_footprint: &str,
        body_fallback: Option<&str>,
    ) -> Value {
        json!({
            "omissions": self.omissions(shapes, layers),
            "fallbacks": observed_fallbacks(verified_footprint, body_fallback)
        })
    }
}

/// Layer offsets are shape-specific. An unfamiliar command has no inferred
/// layer, and records such as standalone HOLE do not carry a layer ID.
fn record_layer<'a>(kind: &str, fields: &[&'a str]) -> Option<&'a str> {
    let index = match kind {
        "DIMENSION" | "SOLIDREGION" => 1,
        "ARC" | "COPPERAREA" | "TRACK" => 2,
        "CIRCLE" | "RECT" => 5,
        "PAD" => 6,
        "TEXT" => 7,
        _ => return None,
    };
    fields.get(index).copied().filter(|id| !id.is_empty())
}

fn record_purpose(kind: &str, layer: Option<&str>, fields: &[&str]) -> &'static str {
    // KiCad's EasyEDA importer draws a multi-layer region as a board cutout
    // on Edge.Cuts.
    if kind == "SOLIDREGION" && (fields.get(4) == Some(&"npth") || layer == Some("11")) {
        return "mechanical";
    }
    match (kind, layer) {
        // Bundles name layer 10 BoardOutLine and layer 15 Mechanical.
        ("HOLE", _) | (_, Some("10" | "15")) => "mechanical",
        ("PAD" | "VIA", _) => "electrical",
        // Copper, paste, solder mask, multi-layer, and inner copper layers.
        (_, id) => match id.and_then(|id| id.parse::<u16>().ok()) {
            Some(1 | 2 | 5..=8 | 11 | 21..=50) => "electrical",
            Some(3 | 4 | 12..=14 | 99..=101) => "artwork",
            _ => "unknown",
        },
    }
}

fn observed_fallbacks(verified_footprint: &str, body_fallback: Option<&str>) -> Option<Vec<Value>> {
    let footprint = copperpour_sexp::parse_sexp(verified_footprint).ok()?;
    let mut fallbacks = Vec::new();
    // Source silk is written as lines and circles, so a silk rectangle is
    // the generated outline that no source silk replaced on its layer.
    for layer in ["F.SilkS", "B.SilkS"] {
        if footprint
            .find_all("fp_rect")
            .iter()
            .any(|shape| shape.find_str("layer") == Some(layer))
        {
            fallbacks.push(json!({
                "kind": "silkscreen",
                "layer": layer,
                "reason": "no_usable_source_silk"
            }));
        }
    }
    // The generated outline is the only polygon on the fab layer, on the
    // side of the copper pads.
    if let Some(reason) = body_fallback {
        for layer in ["F.Fab", "B.Fab"] {
            if footprint
                .find_all("fp_poly")
                .iter()
                .any(|shape| shape.find_str("layer") == Some(layer))
            {
                fallbacks.push(json!({
                    "kind": "fabrication_body",
                    "layer": layer,
                    "reason": reason
                }));
            }
        }
    }
    Some(fallbacks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omissions_read_each_record_types_layer_and_purpose() {
        let shapes: Vec<Value> = [
            "TRACK~1~3~~0 0 10 0~gge1~0",
            "TRACK~1~3~~0 0 10 10~gge2~0",
            "TRACK~1~15~~0 0 10 0~gge3~0",
            "TRACK~1~5~~0 0 10 0~gge3~0",
            "TRACK~1~8~~0 0 10 0~gge3~0",
            "TRACK~1~9~~0 0 10 0~gge3~0",
            "TRACK~1~11~~0 0 10 0~gge3~0",
            "TRACK~1~21~~0 0 10 0~gge3~0",
            "TRACK~1~50~~0 0 10 0~gge3~0",
            "TRACK~1~51~~0 0 10 0~gge3~0",
            "TRACK~1~99~~0 0 10 0~gge3~0",
            "TRACK~1~100~~0 0 10 0~gge3~0",
            "ARC~1~4~~M 0 0 A 1 1 0 0 1 2 0~~gge4~0",
            "CIRCLE~0~0~1~0.5~101~gge5~0",
            "RECT~0~0~10~10~12~gge6~0~0.5~none",
            "TEXT~N~0~0~0.8~0~0~13~~4.5~VAL~M 0 0~~gge7~0",
            "PAD~RECT~0~0~1~1~1~~1~0~0 0~0~gge8",
            "COPPERAREA~1~2~GND~M 0 0 L 1 0 1 1 Z~1~solid~gge9",
            "DIMENSION~14~M 0 0 L 10 0~gge10",
            "SOLIDREGION~1~GND~M 0 0 L 1 0 1 1 Z~solid~gge11",
            "SOLIDREGION~11~~M 0 0 L 1 0 1 1 Z~solid~gge12",
            "SOLIDREGION~12~~M 0 0 L 1 0 1 1 Z~npth~gge13",
            "SOLIDREGION~10~~M 0 0 L 1 0 1 1 Z~solid~gge14",
            "PAD~RECT~0~0~1~1~MULTIPLAYER~~2~0.3~0 0~0~gge15",
            "VIA~0~0~2~GND~0.6~gge16~0",
            "HOLE~0~0~1~gge17~0",
            "TRACK~1~~~0 0 10 0~gge18~0",
            "LIB~0~0~package`X`",
            "",
            "SVGNODE~{}",
        ]
        .into_iter()
        .map(Value::from)
        .chain([json!(1)])
        .collect();
        let layers = json!(["3~TopSilkLayer~#ffcc00", "4~", "101~ComponentPolarityLayer"]);
        let omissions = Coverage::new(&shapes).omissions(&shapes, &layers);
        let entry =
            |kind: &str, layer: Option<&str>, name: Option<&str>, count, reason, purpose| {
                json!({"record_type": kind, "source_layer_id": layer, "source_layer_name": name,
                   "count": count, "reason": reason, "purpose": purpose})
            };
        let unsupported = |kind, layer: Option<&str>, purpose| {
            entry(kind, layer, None, 1, "unsupported_record", purpose)
        };
        let mut expected = vec![
            entry(
                "TRACK",
                Some("3"),
                Some("TopSilkLayer"),
                2,
                "unsupported_record",
                "artwork",
            ),
            unsupported("TRACK", Some("15"), "mechanical"),
            unsupported("TRACK", Some("5"), "electrical"),
            unsupported("TRACK", Some("8"), "electrical"),
            unsupported("TRACK", Some("9"), "unknown"),
            unsupported("TRACK", Some("11"), "electrical"),
            unsupported("TRACK", Some("21"), "electrical"),
            unsupported("TRACK", Some("50"), "electrical"),
            unsupported("TRACK", Some("51"), "unknown"),
            unsupported("TRACK", Some("99"), "artwork"),
            unsupported("TRACK", Some("100"), "artwork"),
            unsupported("ARC", Some("4"), "artwork"),
            entry(
                "CIRCLE",
                Some("101"),
                Some("ComponentPolarityLayer"),
                1,
                "unsupported_record",
                "artwork",
            ),
            unsupported("RECT", Some("12"), "artwork"),
            unsupported("TEXT", Some("13"), "artwork"),
            unsupported("PAD", Some("1"), "electrical"),
            unsupported("COPPERAREA", Some("2"), "electrical"),
            unsupported("DIMENSION", Some("14"), "artwork"),
            unsupported("SOLIDREGION", Some("1"), "electrical"),
            unsupported("SOLIDREGION", Some("11"), "mechanical"),
            unsupported("SOLIDREGION", Some("12"), "mechanical"),
            unsupported("SOLIDREGION", Some("10"), "mechanical"),
            unsupported("PAD", Some("MULTIPLAYER"), "electrical"),
            unsupported("VIA", None, "electrical"),
            unsupported("HOLE", None, "mechanical"),
            unsupported("TRACK", None, "unknown"),
            unsupported("LIB", None, "unknown"),
            entry("unknown", None, None, 2, "malformed_record", "unknown"),
        ];
        let key = |value: &Value| value.to_string();
        expected.sort_by_key(key);
        let mut actual = omissions.clone();
        actual.sort_by_key(key);
        assert_eq!(actual, expected);
    }
}
