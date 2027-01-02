//! The signal path from a net on through its series parts, for the
//! `through_prefixes` argument of `get_net_connections`.

use super::{Pin, ProjectNets};
use crate::mcp::protocol::CallToolResult;
use crate::tools::netclass_pattern::ref_prefix;
use crate::tools::sch_connectivity::{NetGraph, NetRoot, net_graph_for, saved_net_labels};
use crate::tools::sch_label_rename::unescaped;
use crate::tools::{BoundedList, invalid_arg, opt_str_list, response_limit};
use copperpour_sexp::SexpNode;
use copperpour_sexp::geometry::PinTransform;
use copperpour_sexp::schematic::{
    LibPin, extract_placed_pins, extract_wires, find_lib_symbol, symbol_instance,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// What one sheet file draws on a net with a power symbol or a `PWR_FLAG`.
/// KiCad's export leaves both out, and a global label on the net takes its name.
pub(super) struct SheetRails {
    graph: NetGraph,
    roots: HashSet<NetRoot>,
}

impl SheetRails {
    pub(super) fn of(tree: &SexpNode) -> Self {
        let mut graph = net_graph_for(tree, &extract_wires(tree), &saved_net_labels(tree));
        let library = tree
            .find("lib_symbols")
            .map(|lib| lib.find_all("symbol"))
            .unwrap_or_default();
        let mut roots = HashSet::new();
        for node in tree.find_all("symbol") {
            let Some(placed) = symbol_instance(node) else {
                continue;
            };
            let Some(lib) = find_lib_symbol(&library, &placed) else {
                continue;
            };
            if lib.find("power").is_some() {
                for pin in extract_placed_pins(node, lib, placed.unit) {
                    let (x, y) = graph.pin_position(&pin, placed.pin_transform());
                    roots.insert(graph.root_at(x, y));
                }
            }
        }
        Self { graph, roots }
    }

    pub(super) fn holds(&mut self, pin: &LibPin, placed: PinTransform) -> bool {
        let (x, y) = self.graph.pin_position(pin, placed);
        self.roots.contains(&self.graph.root_at(x, y))
    }

    /// What the export calls those nets where the name is a global one, for a
    /// rail whose parts are all on other sheets. A label saves `/` as `{slash}`.
    pub(super) fn global_names(&self) -> impl Iterator<Item = String> {
        let global = |root: &&NetRoot| self.graph.primary_name_is_global(**root);
        let roots = self.roots.iter().filter(global);
        roots.filter_map(|root| Some(unescaped(&self.graph.name_of_root(*root)?)))
    }
}

/// The caller's `through_prefixes` and `limit`.
pub(in super::super) struct Series {
    prefixes: Vec<String>,
    limit: usize,
}

impl Series {
    pub(in super::super) fn schema() -> Value {
        json!({
            "type": "array",
            "items": { "type": "string", "minLength": 1 },
            "minItems": 1,
            "uniqueItems": true,
            "description": "Project scope only: reference prefixes of the parts to pass through, \
             e.g. [\"R\", \"FB\"]; R does not take in RN1. Only fitted two-pin parts are passed; \
             the path ends at any other. The named net is walked from even if it is a power net."
        })
    }

    pub(in super::super) fn limit_schema() -> Value {
        json!({
            "type": "integer", "minimum": 0,
            "description": "Only with through_prefixes: most rows listed in each of far_ends and \
             stopped_at, nearest first, 50 if left out; the counts cover all. pins is never cut."
        })
    }

    pub(in super::super) fn of(args: &Value) -> Result<Option<Self>, CallToolResult> {
        let Some(prefixes) = opt_str_list(args, "through_prefixes")? else {
            return match args.get("limit") {
                None => Ok(None),
                Some(_) => Err(invalid_arg("limit", "applies only with through_prefixes")),
            };
        };
        if args["scope"] != "project" {
            return Err(invalid_arg(
                "through_prefixes",
                "applies only with scope \"project\"",
            ));
        }
        let limit = response_limit(args, 50)?;
        Ok(Some(Self { prefixes, limit }))
    }
}

/// A net the walk reached, and the part it was reached through: the index of
/// the net before it, and the part's reference.
struct Reached<'a> {
    net: &'a str,
    by: Option<(usize, &'a str)>,
}

/// A part the walk did not go on from: the index of the net before it, the
/// part's reference, the net it leads to and why the walk ends there.
type Stop<'a> = (usize, &'a str, &'a str, &'static str);

fn path<'a>(reached: &[Reached<'a>], mut at: usize) -> Vec<&'a str> {
    let mut parts = Vec::new();
    while let Some((before, part)) = reached[at].by {
        parts.push(part);
        at = before;
    }
    parts.reverse();
    parts
}

impl ProjectNets {
    /// The pins reached from `start` through the caller's parts, breadth first,
    /// so each has a path of the fewest parts. Every part passed is on the path
    /// of a far end or of a stop.
    pub(super) fn trace(&self, start: &str, series: &Series) -> Result<Value, CallToolResult> {
        let links = self.links(&series.prefixes)?;
        let mut reached = vec![Reached {
            net: start,
            by: None,
        }];
        let mut seen = BTreeSet::from([start]);
        let mut passed = BTreeSet::new();
        let mut far_ends: Vec<(usize, &Pin, &String)> = Vec::new();
        let mut stops: Vec<Stop<'_>> = Vec::new();
        let mut at = 0;
        while at < reached.len() {
            let net = reached[at].net;
            let mut leads_on = false;
            for pad in &self.nets[net] {
                let part = pad.0.as_str();
                let Some([one, other]) = links.get(part) else {
                    if at > 0 {
                        far_ends.extend(self.pads[pad].keys().map(|pin| (at, pad, pin)));
                        leads_on = true;
                    }
                    continue;
                };
                if !passed.insert(part) {
                    continue;
                }
                leads_on = true;
                let far = if *one == net { *other } else { *one };
                let reason = if seen.contains(far) {
                    "already_reached"
                } else if self.power_symbols.contains(far) {
                    "power_symbol"
                } else if self.power_pins.contains(far) {
                    "power_pin"
                } else {
                    seen.insert(far);
                    reached.push(Reached {
                        net: far,
                        by: Some((at, part)),
                    });
                    continue;
                };
                stops.push((at, part, far, reason));
            }
            if let (false, Some((before, part))) = (leads_on, reached[at].by) {
                // Another part here was passed from its other net: a loop.
                let open = self.nets[net].iter().all(|pad| pad.0 == part);
                let reason = if open { "open" } else { "already_reached" };
                stops.push((before, part, net, reason));
            }
            at += 1;
        }
        // Nearest first: a stop found on the far net was pushed after longer ones.
        stops.sort_by_key(|stop| stop.0);
        let far_ends = BoundedList::new(&far_ends, series.limit);
        let stops = BoundedList::new(&stops, series.limit);
        let ends = far_ends.items.iter().map(|&(at, pad, pin)| {
            let mut row = self.row(pad, pin);
            row["net"] = json!(reached[at].net);
            row["through"] = json!(path(&reached, at));
            row
        });
        let stopped = stops.items.iter().map(|&(before, part, net, reason)| {
            let mut through = path(&reached, before);
            through.push(part);
            json!({"net":net, "through":through, "reason":reason})
        });
        Ok(json!({
            "far_ends": ends.collect::<Vec<_>>(),
            "far_ends_count": far_ends.count,
            "far_ends_truncated": far_ends.truncated,
            "stopped_at": stopped.collect::<Vec<_>>(),
            "stopped_at_count": stops.count,
            "stopped_at_truncated": stops.truncated,
        }))
    }

    /// The fitted two-pin parts with one of the prefixes, by reference, each
    /// with the net of either pin. A pin on several pads is one pin.
    fn links(&self, prefixes: &[String]) -> Result<BTreeMap<&str, [&str; 2]>, CallToolResult> {
        let held: BTreeSet<&str> = self.parts.keys().map(|part| ref_prefix(part)).collect();
        let unknown: Vec<&str> = prefixes
            .iter()
            .map(String::as_str)
            .filter(|prefix| !held.contains(prefix))
            .collect();
        if !unknown.is_empty() {
            let held: Vec<&str> = held.into_iter().collect();
            return Err(invalid_arg(
                "through_prefixes",
                format!(
                    "no part has the prefix {}; the project's are {}",
                    unknown.join(", "),
                    held.join(", ")
                ),
            ));
        }
        let mut pins = BTreeMap::<&str, BTreeMap<&str, &str>>::new();
        for (net, pads) in &self.nets {
            for pad in pads {
                let listed = prefixes.iter().any(|prefix| prefix == ref_prefix(&pad.0));
                let fitted = self
                    .parts
                    .get(&pad.0)
                    .is_some_and(|part| !part.dnp && !part.exclude_from_board);
                if listed && fitted {
                    let on_net = self.pads[pad]
                        .keys()
                        .map(|pin| (pin.as_str(), net.as_str()));
                    pins.entry(&pad.0).or_default().extend(on_net);
                }
            }
        }
        Ok(pins
            .into_iter()
            .filter_map(|(part, nets)| {
                let nets: Vec<&str> = nets.into_values().collect();
                Some((part, nets.try_into().ok()?))
            })
            .collect())
    }
}
