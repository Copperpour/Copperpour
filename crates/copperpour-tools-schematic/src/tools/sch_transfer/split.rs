//! Designer-specified cuts and ports for a checked cross-sheet transfer.

use super::{Request, handle_transfer, object_blocks, transfer_schema};
use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::tool;
use crate::tools::{
    ToolDef, invalid_arg, junction_exit_points,
    sch_connectivity::{NetRoot, kicad_schematic_mm, schematic_point},
    sch_hierarchy,
    sch_split_plan::{self, SymbolId},
    sch_wiring::{
        RouteGuard, insert_before_close, insert_wire_with_uuids,
        reconcile_junctions_after_wire_deletions,
    },
};
use anyhow::{Context, Result, ensure};
use copperpour_schematic_editor as cse;
use copperpour_sexp::schematic::{Wire, extract_wires};
use copperpour_sexp::{SexpEdit, SexpNode, apply_edits, parse_sexp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Digest;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const OPERATION: &str = "apply_schematic_split";
// Each port and each route leg re-reads a whole sheet.
const MAX_PORTS: usize = 64;
const MAX_ROUTE_POINTS: usize = 64;
type Point = (f64, f64);

#[cfg(test)]
mod tests;

pub(in crate::tools) fn split_tool() -> ToolDef {
    let mut schema = transfer_schema();
    let point = json!({
        "type":"array", "minItems":2, "maxItems":2, "items":{"type":"number"}
    });
    let route = json!({"type":"array", "minItems":2, "maxItems":MAX_ROUTE_POINTS, "items":point});
    schema["properties"]["boundary"] = json!({
        "type":"object", "additionalProperties":false,
        "properties":{
            "cut_wire_uuids":{"type":"array", "uniqueItems":true, "items":{"type":"string"},
                "description":"Only the crossing wires to delete; use an empty array for a name-only boundary."},
            "keep_global_names":{"type":"array", "uniqueItems":true, "items":{"type":"string"},
                "description":"Every name the block's project-wide nets carry on this sheet, each confirmed to keep its scope."},
            "ports":{"type":"array", "maxItems":MAX_PORTS, "items":{
                "type":"object", "additionalProperties":false,
                "properties":{
                    "name":{"type":"string"},
                    "shape":{"type":"string", "enum":sch_hierarchy::ALLOWED_PIN_TYPES},
                    "parent_side":{"type":"string", "enum":["left","right","top","bottom"]},
                    "child_label_rotation":{"type":"integer", "enum":[0,90,180,270]},
                    "parent_route_mm":route,
                    "child_route_mm":route
                },
                "required":["name","shape","parent_side","child_label_rotation","parent_route_mm","child_route_mm"]
            }, "description":"One matching pin and hierarchical label per boundary signal. Routes start on retained and moved wiring respectively and end at the new port. Use final sheet coordinates."}
        },
        "required":["cut_wire_uuids","keep_global_names","ports"]
    });
    schema["required"]
        .as_array_mut()
        .unwrap()
        .push(json!("boundary"));
    tool!(
        "apply_schematic_split",
        "Preview or apply a designer-specified split into an existing direct child sheet. \
         Stage the selected objects, crossing wire cuts, and matching hierarchical ports \
         together. Requires kicad-cli to check the uncut project against the finished split. \
         Dry run is the default; apply requires its exact plan_revision. Updates the linked \
         project PCB in the same journaled transaction or refuses without writing. \
         When several projects in the same folder place both sheets, every one of them is \
         checked and updated together.",
        schema,
        |args, ctx| async move { handle_transfer(args, ctx, OPERATION).await }
    )
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Boundary {
    cut_wire_uuids: BTreeSet<String>,
    keep_global_names: BTreeSet<String>,
    ports: Vec<Port>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Port {
    name: String,
    shape: String,
    parent_side: String,
    #[serde(deserialize_with = "quarter_turn")]
    child_label_rotation: u16,
    parent_route_mm: Vec<Point>,
    child_route_mm: Vec<Point>,
}

/// The schema accepts `90.0` as the integer 90; echo it as an integer.
fn quarter_turn<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u16, D::Error> {
    let degrees = f64::deserialize(deserializer)?;
    if [0.0, 90.0, 180.0, 270.0].contains(&degrees) {
        Ok(degrees as u16)
    } else {
        Err(serde::de::Error::custom(format!(
            "{degrees} is not a quarter turn"
        )))
    }
}

impl Boundary {
    pub(super) fn from_args(args: &Value) -> Result<Self, CallToolResult> {
        serde_json::from_value(args["boundary"].clone())
            .map_err(|error| invalid_arg("boundary", error.to_string()))
    }
}

#[derive(Debug, thiserror::Error)]
#[error("The designer-specified boundary was refused")]
pub(super) struct Refused(pub CallToolResult);

impl Refused {
    /// The shared analysis names `plan_schematic_split` in its refusals.
    fn from_analysis(mut result: CallToolResult) -> Self {
        if let [ToolContent::Text { text }] = result.content.as_mut_slice()
            && let Ok(mut body) = serde_json::from_str::<Value>(text)
            && body["error"]["kind"] == "plan_blocked"
        {
            body["error"]["operation"] = json!(OPERATION);
            *text = body.to_string();
        }
        Self(result)
    }
}

pub(super) struct StagedBoundary<'a> {
    pub cut_source: String,
    pub local_aliases: BTreeSet<String>,
    pub global_pins: sch_split_plan::GlobalNetPins,
    sheet_uuid: &'a str,
    boundary: &'a Boundary,
    ports: Vec<StagedPort<'a>>,
    removed_junctions: Vec<String>,
}

struct StagedPort<'a> {
    choice: &'a Port,
    parent: Route,
    child: Route,
}

impl<'a> StagedBoundary<'a> {
    pub(super) fn cut(
        boundary: &'a Boundary,
        request: &'a Request,
        source: &str,
        tree: &SexpNode,
        selected: &BTreeSet<String>,
    ) -> Result<Self> {
        let (_, sheet_uuid) = request
            .destination_sheet_instance
            .rsplit_once('/')
            .filter(|(parent, _)| *parent == request.source_sheet_instance)
            .context("The split destination must be a direct child of the source sheet")?;
        let requested: Vec<_> = tree
            .find_all("symbol")
            .into_iter()
            .filter_map(|symbol| {
                let uuid = symbol.find_str("uuid")?;
                let reference = symbol.property_value("Reference")?;
                (selected.contains(uuid) && !crate::tools::is_power_symbol_reference(reference))
                    .then_some(SymbolId {
                        uuid,
                        unit: symbol
                            .find_str("unit")
                            .and_then(|unit| unit.parse().ok())
                            .unwrap_or(1),
                    })
            })
            .collect();
        ensure!(
            !requested.is_empty(),
            "Select at least one placed part to split"
        );
        let mut analysis =
            sch_split_plan::analyze(tree, &requested, None).map_err(Refused::from_analysis)?;
        ensure!(
            boundary.keep_global_names == analysis.global_names,
            "Explicitly confirm the unchanged global scope of exactly {:?}",
            analysis.global_names
        );
        let mut signals = BTreeSet::new();
        let mut names = BTreeSet::new();
        let mut local_aliases = BTreeSet::new();
        let mut ports = Vec::new();
        for (index, port) in boundary.ports.iter().enumerate() {
            let field = |name: &str| format!("boundary.ports[{index}].{name}");
            if let Some(reason) = sch_split_plan::scalar_name_problem(&port.name, "sheet pin") {
                return Err(invalid(&field("name"), reason));
            }
            let name_key = sch_split_plan::port_collision_key(&port.name);
            if !names.insert(name_key.clone()) {
                return Err(invalid(
                    &field("name"),
                    format!("more than one port uses the sheet pin name '{}'", port.name),
                ));
            }
            let parent = Route::new(&port.parent_route_mm, &field("parent_route_mm"))?;
            let child = Route::new(&port.child_route_mm, &field("child_route_mm"))?;
            let root =
                root_at_anchor(&mut analysis.nets, tree, parent.start()).with_context(|| {
                    format!(
                        "Parent route for '{}' must start at a saved pin or wire end",
                        port.name
                    )
                })?;
            let child_anchor = child.start();
            let before_move = (
                child_anchor.0 - request.offset_x_mm,
                child_anchor.1 - request.offset_y_mm,
            );
            let child_root = root_at_anchor(&mut analysis.nets, tree, before_move);
            let aliases = analysis
                .signals
                .get(&root)
                .filter(|_| child_root == Some(root))
                .with_context(|| {
                    format!(
                        "Both routes for '{}' must start on the same original boundary signal",
                        port.name
                    )
                })?;
            ensure!(
                analysis
                    .child_aliases
                    .get(&name_key)
                    .is_none_or(|roots| roots.iter().all(|other| *other == root)),
                "Sheet pin '{}' matches a different net in the block",
                port.name
            );
            ensure!(
                signals.insert(root),
                "Boundary signal for '{}' has more than one port",
                port.name
            );
            local_aliases.extend(aliases.iter().cloned());
            ports.push(StagedPort {
                choice: port,
                parent,
                child,
            });
        }
        let missing: Vec<_> = analysis
            .signal_names
            .iter()
            .filter(|(root, _)| !signals.contains(*root))
            .map(|(_, name)| name)
            .collect();
        ensure!(
            missing.is_empty(),
            "Supply one reviewed port for every boundary signal; missing {missing:?}"
        );

        let items = object_blocks(source)?;
        let wires: BTreeMap<_, _> = extract_wires(tree)
            .into_iter()
            .filter_map(|wire| Some((wire.uuid.clone()?, wire)))
            .collect();
        let mut cuts = Vec::new();
        let mut removed_wires = Vec::new();
        for uuid in &boundary.cut_wire_uuids {
            if !analysis.boundary_wires.contains(uuid) || selected.contains(uuid) {
                return Err(invalid(
                    "boundary.cut_wire_uuids",
                    format!("{uuid} is not an unselected crossing wire"),
                ));
            }
            let &(start, end) = &items[uuid];
            cuts.push(SexpEdit::delete(start, end));
            removed_wires.push(wires[uuid].clone());
        }
        let cut_source = apply_edits(source.to_owned(), cuts);
        let (cut_source, _, _) =
            reconcile_junctions_after_wire_deletions(cut_source, &removed_wires, &[]);
        let after = object_blocks(&cut_source)?;
        let removed_junctions: Vec<_> = tree
            .find_all("junction")
            .into_iter()
            .filter_map(|junction| junction.find_str("uuid"))
            .filter(|uuid| !after.contains_key(*uuid))
            .map(str::to_owned)
            .collect();
        for group in tree.find_all("group") {
            let members = group
                .find("members")
                .and_then(SexpNode::children)
                .context("Cannot verify schematic group membership")?;
            ensure!(
                !members.iter().filter_map(SexpNode::as_str).any(|uuid| {
                    boundary.cut_wire_uuids.contains(uuid)
                        || removed_junctions.iter().any(|junction| junction == uuid)
                }),
                "Boundary cuts would remove a grouped item; ungroup it first"
            );
        }
        Ok(Self {
            cut_source,
            local_aliases,
            global_pins: analysis.global_pins,
            sheet_uuid,
            boundary,
            ports,
            removed_junctions,
        })
    }

    pub(super) fn reconnect(
        self,
        parent: &mut String,
        child: &mut String,
        revision: &str,
        mut existing_ids: BTreeSet<String>,
    ) -> Result<Value> {
        // The same reviewed inputs must rebuild byte-identical candidates. Keep
        // the IDs disjoint from all existing objects, even those cut or moved.
        let mut serial = 0u64;
        let mut next_uuid = || loop {
            serial += 1;
            let hash = sha2::Sha256::digest(format!("{revision}:{serial}").as_bytes());
            let mut bytes = [0; 16];
            bytes.copy_from_slice(&hash[..16]);
            let uuid = uuid::Builder::from_custom_bytes(bytes)
                .into_uuid()
                .to_string();
            if existing_ids.insert(uuid.clone()) {
                break uuid;
            }
        };
        let mut reports = Vec::new();
        for (
            index,
            StagedPort {
                choice: port,
                parent: parent_route,
                child: child_route,
            },
        ) in self.ports.into_iter().enumerate()
        {
            let parent_tree = parse_sexp(parent)?;
            let child_tree = parse_sexp(child)?;
            let parent_guard = parent_route.guard(&parent_tree)?;
            let child_guard = child_route.guard(&child_tree)?;

            let items = object_blocks(parent)?;
            let &(start, end) = items
                .get(self.sheet_uuid)
                .context("Child placement is missing")?;
            let sheet_text = &parent[start..end];
            let sheet = cse::Sheet::from_sexp(&cse::sexp::parser::parse(sheet_text)?)?;
            let key = sch_split_plan::port_collision_key(&port.name);
            ensure!(
                !sheet
                    .pins
                    .iter()
                    .any(|pin| sch_split_plan::port_collision_key(&pin.name) == key)
                    && !child_tree
                        .find_all("hierarchical_label")
                        .into_iter()
                        .filter_map(|label| label.get(1)?.as_str())
                        .any(|name| sch_split_plan::port_collision_key(name) == key),
                "Child already has a port named '{}'",
                port.name
            );
            let parent_at = parent_route.end();
            let child_at = child_route.end();
            let field = format!(
                "boundary.ports[{index}].parent_route_mm[{}]",
                parent_route.points.len() - 1
            );
            let rotation =
                sch_hierarchy::checked_pin_rotation(&sheet, &port.parent_side, parent_at, &field)
                    .map_err(Refused)?;
            let mut pin = cse::SheetPin::new(&port.name, &port.shape, parent_at.0, parent_at.1);
            pin.at.rotation = Some(rotation);
            pin.uuid = next_uuid();
            let mut label = cse::HierarchicalLabel {
                text: port.name.clone(),
                shape: Some(port.shape.clone()),
                at: cse::types::At::new(child_at.0, child_at.1),
                uuid: next_uuid(),
                effects: None,
                fields_autoplaced: None,
                raw_sub_nodes: Vec::new(),
            };
            label.set_rotation(f64::from(port.child_label_rotation));
            let pin_text = cse::sexp::writer::write_at_depth(&pin.to_sexp(), "\t", 2);
            let label_text = cse::sexp::writer::write_schematic_item(&label.to_sexp(), "\t");
            let proposed_parent = apply_edits(
                parent.clone(),
                vec![SexpEdit::insert(
                    end - 1,
                    copperpour_sexp::writer::as_written_into(&format!("\n{pin_text}\t"), parent),
                )],
            );
            *parent = parent_route
                .connect(proposed_parent, &parent_guard, &mut next_uuid)
                .with_context(|| format!("Parent route for '{}'", port.name))?;
            *child = child_route
                .connect(
                    insert_before_close(child, &label_text),
                    &child_guard,
                    &mut next_uuid,
                )
                .with_context(|| format!("Child route for '{}'", port.name))?;
            reports.push(json!({
                "name": label.text, "shape": pin.pin_type, "parent_side": port.parent_side,
                "parent_pin_uuid": pin.uuid, "child_label_uuid": label.uuid,
                "child_label_rotation": port.child_label_rotation,
                "parent_route_mm": parent_route.points, "child_route_mm": child_route.points,
            }));
        }
        Ok(json!({
            "cut_wire_uuids": self.boundary.cut_wire_uuids,
            "removed_junction_uuids": self.removed_junctions,
            "keep_global_names": self.boundary.keep_global_names,
            "ports": reports,
        }))
    }
}

fn invalid(field: &str, reason: impl AsRef<str>) -> anyhow::Error {
    Refused(invalid_arg(field, reason.as_ref())).into()
}

fn saved_point((x, y): Point) -> Point {
    (kicad_schematic_mm(x), kicad_schematic_mm(y))
}

fn key((x, y): Point) -> (i64, i64) {
    schematic_point(x, y)
}

fn wire_ends(wires: &[Wire]) -> impl Iterator<Item = Point> + '_ {
    wires.iter().flat_map(|w| w.ends())
}

fn root_at_anchor(
    nets: &mut crate::tools::sch_connectivity::NetGraph,
    tree: &SexpNode,
    at: Point,
) -> Option<NetRoot> {
    is_anchor(tree, at).then(|| nets.root_at(at.0, at.1))
}

fn is_anchor(tree: &SexpNode, at: Point) -> bool {
    junction_exit_points(tree)
        .into_iter()
        .chain(wire_ends(&extract_wires(tree)))
        .any(|point| key(point) == key(at))
}

struct Route {
    points: Vec<Point>,
}

impl Route {
    fn new(points: &[Point], field: &str) -> Result<Self> {
        if points.len() < 2 {
            return Err(invalid(field, "needs an anchor and a port position"));
        }
        if !points
            .iter()
            .all(|&(x, y)| x.abs() <= 100_000.0 && y.abs() <= 100_000.0)
        {
            return Err(invalid(
                field,
                "coordinates must be finite and within 100000 mm",
            ));
        }
        let points: Vec<_> = points.iter().copied().map(saved_point).collect();
        if !points.windows(2).all(|pair| {
            let (a, b) = (key(pair[0]), key(pair[1]));
            a != b && (a.0 == b.0 || a.1 == b.1)
        }) {
            return Err(invalid(
                field,
                "must have nonzero horizontal or vertical legs",
            ));
        }
        Ok(Self { points })
    }

    fn end(&self) -> Point {
        *self.points.last().unwrap()
    }

    fn start(&self) -> Point {
        self.points[0]
    }

    fn guard(&self, before: &SexpNode) -> Result<RouteGuard> {
        let anchor = self.start();
        ensure!(
            is_anchor(before, anchor),
            "Route anchor has no retained pin or wire end after transfer"
        );
        RouteGuard::for_drawn_anchor(before, anchor).context("Cannot resolve route pin geometry")
    }

    fn connect(
        &self,
        mut candidate: String,
        guard: &RouteGuard,
        next_uuid: &mut impl FnMut() -> String,
    ) -> Result<String> {
        for leg in self.points.windows(2) {
            let tree = parse_sexp(&candidate)?;
            candidate = insert_wire_with_uuids(
                candidate,
                Some(&tree),
                &junction_exit_points(&tree),
                leg[0],
                leg[1],
                true,
                &mut *next_uuid,
            );
        }
        let joins = guard.foreign_joins(&parse_sexp(&candidate)?);
        ensure!(joins.is_empty(), "Foreign join: {}", joins.join(", "));
        Ok(candidate)
    }
}
