//! Validate explicit decoupling intent before the score filters out any capacitors.

use super::{decoupling_limit_mm, is_ground_like_net, ref_prefix, round6};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::{invalid_arg, require_array, require_str};
use copperpour_sexp::board::{
    FootprintCourtyard, PadSite, PcbConnectivityIndex, footprint_reference_str, footprints,
};
use copperpour_sexp::parser::SexpNode;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

const FIELD: &str = "decoupling_associations";

pub(super) struct Request<'a> {
    cap: &'a str,
    ic: &'a str,
    pin: &'a str,
}

pub(super) fn parse(args: &Value) -> Result<Vec<Request<'_>>, CallToolResult> {
    if args.get(FIELD).is_none() {
        return Ok(Vec::new());
    }
    let mut seen = BTreeSet::new();
    let mut requests = Vec::new();
    for (i, entry) in require_array(args, FIELD)?.iter().enumerate() {
        let field = format!("{FIELD}[{i}]");
        let read = |key| {
            let path = format!("{field}.{key}");
            let value = require_str(entry, key)
                .map_err(|_| invalid_arg(&path, "missing or not a string"))?;
            if value.trim().is_empty() {
                return Err(invalid_arg(&path, "must not be blank"));
            }
            Ok(value)
        };
        let cap = read("capacitor_reference")?;
        let ic = read("ic_reference")?;
        let pin = read("pin_number")?;
        if entry.as_object().is_some_and(|fields| fields.len() > 3) {
            return Err(invalid_arg(&field, "unexpected association field"));
        }
        if !seen.insert(cap) {
            return Err(invalid_arg(
                &field,
                format!("{cap} -> {ic}.{pin}: capacitor listed more than once"),
            ));
        }
        requests.push(Request { cap, ic, pin });
    }
    Ok(requests)
}

pub(super) struct SupplyPin<'a> {
    pub pad: &'a PadSite,
    pub net: &'a str,
    pub distance_mm: f64,
}

pub(super) fn resolve<'a>(
    requests: &[Request<'_>],
    tree: &SexpNode,
    parts: &[FootprintCourtyard],
    values: &HashMap<String, String>,
    index: &'a PcbConnectivityIndex,
) -> Result<HashMap<&'a str, SupplyPin<'a>>, CallToolResult> {
    let mut pins = HashMap::new();
    if requests.is_empty() {
        return Ok(pins);
    }
    // The connectivity index groups pads by reference. Never pool two footprints'
    // evidence, even if a sheet selection would hide one of them.
    let mut by_ref: HashMap<&str, Vec<&SexpNode>> = HashMap::new();
    for fp in footprints(tree) {
        if let Some(reference) = footprint_reference_str(fp) {
            by_ref.entry(reference).or_default().push(fp);
        }
    }
    for (i, &Request { cap, ic, pin }) in requests.iter().enumerate() {
        let field = format!("{FIELD}[{i}]");
        let invalid = |why: String| invalid_arg(&field, format!("{cap} -> {ic}.{pin}: {why}"));
        for (reference, prefix) in [(cap, "C"), (ic, "U")] {
            let Some(matches) = by_ref.get(reference) else {
                return Err(invalid(format!("{reference} is not on this board")));
            };
            if matches.len() > 1 {
                let candidates = matches
                    .iter()
                    .filter_map(|fp| fp.find_str("uuid"))
                    .map(str::to_owned)
                    .collect();
                return Err(CallToolResult::error_kind(
                    ToolErrorKind::AmbiguousTarget {
                        target: reference.to_owned(),
                        candidates,
                    },
                    format!(
                        "{field} {cap} -> {ic}.{pin}: give each {reference} footprint a unique reference"
                    ),
                ));
            }
            if ref_prefix(reference) != prefix {
                return Err(invalid(format!(
                    "expected a {prefix} reference, got {reference}"
                )));
            }
        }
        if values
            .get(cap)
            .and_then(|v| decoupling_limit_mm(v))
            .is_none()
        {
            return Err(invalid(format!("{cap} has no supported decoupling value")));
        }
        if !parts
            .iter()
            .any(|part| part.reference.as_deref() == Some(cap))
        {
            return Err(invalid(format!("{cap} has no scorable footprint geometry")));
        }
        let net = index.net_of_pad(ic, pin).ok_or_else(|| {
            invalid(format!(
                "no connected pad {pin} with readable geometry on {ic}"
            ))
        })?;
        if is_ground_like_net(net) {
            return Err(invalid(format!("{net} is a ground net")));
        }
        // Several physical pads can represent one pin. Measure the shortest
        // pad-anchor distance only within the two named terminals.
        let pads = index.pads_of_net(net);
        let terminals: Vec<_> = pads.iter().filter(|p| p.reference == cap).collect();
        let (terminal, pad, distance_mm) = pads
            .iter()
            .filter(|p| p.reference == ic && p.pad_number == pin)
            .flat_map(|pad| {
                terminals.iter().map(move |terminal| {
                    let distance = (pad.at.0 - terminal.at.0).hypot(pad.at.1 - terminal.at.1);
                    (*terminal, pad, distance)
                })
            })
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .ok_or_else(|| invalid(format!("{cap} has no pad on {net} with readable geometry")))?;
        pins.insert(
            terminal.reference.as_str(),
            SupplyPin {
                pad,
                net,
                // Compare at KiCad's nanometre precision so an exact limit still passes.
                distance_mm: round6(distance_mm),
            },
        );
    }
    Ok(pins)
}
