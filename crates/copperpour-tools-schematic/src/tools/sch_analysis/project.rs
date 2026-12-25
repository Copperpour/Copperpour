//! Project connectivity comes from a fresh KiCad XML export. The saved
//! hierarchy supplies pin locations: one component can span several sheets.
//! The export names pads; KiCad 11 pin maps turn them back into symbol pins.

use super::{invalid_arg, is_power_symbol_reference, malformed_schematic_error};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::saved_hierarchy::{
    SavedHierarchy, SavedHierarchyError, StagedHierarchyError, load_saved_hierarchy_with_stage,
};
use crate::tools::sch_transfer::{RepeatedPads, netlist_partitions, verify_netlist_sheet_coverage};
use crate::tools::symbol_pins::{Stacked, stacked};
use crate::tools::{
    ContextFlavor, ToolContext, cli, resolve_schematic_ownership, revision_conflict_result,
    same_schematic_document, schematic_read_error,
};
use anyhow::{Context, ensure};
use copperpour_sexp::schematic::{LibPin, extract_placed_pins, find_lib_symbol, symbol_instance};
use copperpour_sexp::{DocumentReadError, SexpNode};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

mod pin_map;
#[cfg(all(test, unix))]
mod tests;

use pin_map::{Override, PinMapError, pin_pads};

pub(super) fn scope_schema() -> Value {
    json!({
        "type": "string", "enum": ["sheet", "project"], "default": "sheet",
        "description": "For project, pass the saved root schematic of an annotated hierarchy. \
         Requires kicad-cli. Use annotated references and KiCad net names such as /Left/OUT."
    })
}

pub(super) enum Query<'a> {
    Pin(&'a str, &'a str),
    Component(&'a str),
    Net(&'a str),
    Components(&'a str),
    Singles,
}

pub(super) async fn query(
    args: &Value,
    ctx: &ToolContext<impl ContextFlavor>,
    root: &Path,
    query: Query<'_>,
) -> anyhow::Result<Option<CallToolResult>> {
    match args.get("scope") {
        None => return Ok(None),
        Some(scope) if scope == "sheet" => return Ok(None),
        Some(scope) if scope == "project" => {}
        _ => return Ok(Some(invalid_arg("scope", "expected 'sheet' or 'project'"))),
    }
    let hierarchy = match load_saved_hierarchy_with_stage(root) {
        Ok(hierarchy) => hierarchy,
        Err(StagedHierarchyError::Resolve { path, error }) => {
            return read_failure(&path, DocumentReadError::Document(error.into()));
        }
        Err(StagedHierarchyError::Read { path, error }) => return read_failure(&path, *error),
        Err(StagedHierarchyError::Structure(error)) => {
            return Ok(Some(match error {
                SavedHierarchyError::Invalid { path, reason } => {
                    malformed_schematic_error(&path, format!("{}: {reason}", path.display()))
                }
                missing @ SavedHierarchyError::Missing { .. } => missing.into_tool_result(),
            }));
        }
    };
    let result = project_answer(&ctx.config.kicad_cli, root, &hierarchy, query).await;
    // A save during export can also invalidate a missing-target diagnostic.
    for file in &hierarchy.files {
        let current = match copperpour_sexp::read_consistent_with_stage(&file.path) {
            Ok(content) => content,
            Err(error) => return read_failure(&file.path, error),
        };
        if current != file.content {
            return Ok(Some(revision_conflict_result(
                &file.path,
                "project connectivity",
            )));
        }
    }
    let mut answer = match result {
        Ok(answer) => answer,
        Err(refusal) => return Ok(Some(refusal)),
    };
    answer["scope"] = json!("project");
    answer["source"] = json!("saved_kicad_netlist");
    answer["schematic"] = json!(root);
    Ok(Some(CallToolResult::json(&answer)))
}

fn read_failure(path: &Path, error: DocumentReadError) -> anyhow::Result<Option<CallToolResult>> {
    schematic_read_error(path, error)
        .map(Some)
        .map_err(|error| {
            let message = format!("Cannot read schematic '{}': {error}", path.display());
            error.context(message)
        })
}

fn unavailable(reason: impl std::fmt::Display) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "project connectivity".into(),
            reasons: vec![reason.to_string()],
        },
        format!("Cannot establish saved project connectivity: {reason}"),
    )
}

async fn project_answer(
    cli_path: &str,
    root: &Path,
    hierarchy: &SavedHierarchy,
    query: Query<'_>,
) -> Result<Value, CallToolResult> {
    for file in &hierarchy.files {
        if file.tree.head() != Some("kicad_sch") {
            return Err(malformed_schematic_error(
                &file.path,
                format!(
                    "{}: expected a (kicad_sch ...) document",
                    file.path.display()
                ),
            ));
        }
    }
    let owner = resolve_schematic_ownership(root).map_err(|error| error.into_tool_result())?;
    let root_uuid = if let Some(owner) = &owner {
        owner.single_top_level_sheet().map_err(unavailable)?;
        if !same_schematic_document(root, &owner.root_schematic) {
            return Err(invalid_arg(
                "schematic",
                format!("Pass the saved root {}", owner.root_schematic.display()),
            ));
        }
        &owner.root_uuid
    } else {
        &hierarchy.root_uuid
    };
    let paths = pin_paths(hierarchy, root_uuid)?;
    let xml = export(cli_path, root).await.map_err(unavailable)?;
    let nets = project_nets(&xml, hierarchy, paths).map_err(unavailable)?;
    nets.answer(query)
}

async fn export(cli_path: &str, root: &Path) -> anyhow::Result<String> {
    let dir = tempfile::tempdir()?;
    let output = dir.path().join("project.xml");
    cli::export_netlist(cli_path, root, &output, "kicadxml").await?;
    std::fs::read_to_string(output).context("KiCad did not produce a readable XML netlist")
}

type Pin = (String, String);

/// The saved sheets and resolved pads of one symbol pin.
#[derive(Default)]
struct Placed {
    sheets: BTreeSet<String>,
    pads: BTreeSet<String>,
}
type PinPaths = BTreeMap<Pin, Placed>;
/// The symbol pins on each exported (reference, pad), with their sheets.
type PadPins = BTreeMap<Pin, BTreeMap<String, BTreeSet<String>>>;

// XML's component sheetpath and even its tstamps can describe only the first
// unit. Match the saved unit at each instance instead of using either for pins.
fn pin_paths(hierarchy: &SavedHierarchy, root_uuid: &str) -> Result<PinPaths, CallToolResult> {
    let mut paths = PinPaths::new();
    let mut units = BTreeMap::new();
    let mut placements = Vec::new();
    let mut unit_one = BTreeMap::new();
    for sheet in &hierarchy.instances {
        let file = &hierarchy.files[sheet.file];
        let path = format!(
            "/{root_uuid}{}",
            &sheet.path[1 + hierarchy.root_uuid.len()..]
        );
        let library = file
            .tree
            .find("lib_symbols")
            .map(|lib| lib.find_all("symbol"))
            .unwrap_or_default();
        for node in file.tree.find_all("symbol") {
            let placed = symbol_instance(node)
                .ok_or_else(|| malformed_schematic_error(&file.path, "Invalid symbol placement"))?;
            let lib = find_lib_symbol(&library, &placed).ok_or_else(|| {
                malformed_schematic_error(
                    &file.path,
                    format!(
                        "Missing library definition for {} ({})",
                        placed.reference, placed.lib_id
                    ),
                )
            })?;
            if is_power_symbol_reference(&placed.reference) {
                continue;
            }
            let records: Vec<_> = node
                .find_all("instances")
                .into_iter()
                .flat_map(|instances| instances.find_all("project"))
                .flat_map(|project| {
                    let name = project
                        .get(1)
                        .and_then(SexpNode::as_str)
                        .unwrap_or_default();
                    project
                        .find_all("path")
                        .into_iter()
                        .map(move |record| (name, record))
                })
                .filter(|(_, record)| record.get(1).and_then(SexpNode::as_str) == Some(&path))
                .collect();
            let record = match records.as_slice() {
                [(_, record)] => *record,
                [] => {
                    return Err(unavailable(format!(
                        "Missing saved instance of {} at {path}; repair instance metadata",
                        placed.reference
                    )));
                }
                _ => {
                    let target = format!(
                        "{} at {path}",
                        placed.uuid.as_deref().unwrap_or(&placed.reference)
                    );
                    let mut candidates: Vec<_> = records
                        .iter()
                        .map(|(project, record)| {
                            let reference = record.find_str("reference").unwrap_or("?");
                            let unit = record.find_str("unit").unwrap_or("?");
                            format!("project '{project}': {reference} unit {unit}")
                        })
                        .collect();
                    candidates.sort();
                    return Err(CallToolResult::error_kind(
                        ToolErrorKind::AmbiguousTarget {
                            target: target.clone(),
                            candidates,
                        },
                        format!("Multiple instance records for {target}; repair instance metadata"),
                    ));
                }
            };
            let reference = record
                .find_str("reference")
                .filter(|r| !r.ends_with('?'))
                .ok_or_else(|| {
                    unavailable(format!(
                        "Annotate the symbol at {path} before querying the project"
                    ))
                })?;
            let unit = record
                .find_str("unit")
                .and_then(|u| u.parse().ok())
                .unwrap_or(placed.unit);
            let identity = format!("{path}/{}", placed.uuid.as_deref().unwrap_or(reference));
            if let Some(other) = units.insert((reference.to_owned(), unit), identity.clone()) {
                return Err(CallToolResult::error_kind(
                    ToolErrorKind::AmbiguousTarget {
                        target: reference.into(),
                        candidates: vec![other, identity],
                    },
                    format!(
                        "Reference {reference} unit {unit} is repeated; annotate the project before querying it"
                    ),
                ));
            }
            let over = Override::of(node).map_err(|error| pin_map_error(&file.path, error))?;
            if unit == 1 {
                unit_one.insert(reference, over.clone());
            }
            placements.push(Placement {
                reference,
                path: path.clone(),
                pins: extract_placed_pins(node, lib, unit),
                lib,
                footprint: placed.footprint,
                over,
                file: &file.path,
            });
        }
    }
    // Units 2..N can delegate to unit 1, which may be on a later sheet.
    for placement in placements {
        let over = placement.over.delegated(unit_one.get(placement.reference));
        let pads = pin_pads(placement.lib, &placement.footprint, &over)
            .map_err(|error| pin_map_error(placement.file, error))?;
        for pin in placement.pins {
            let pad = pads.get(&pin.number).unwrap_or(&pin.number).clone();
            let entry = paths
                .entry((placement.reference.to_owned(), pin.number))
                .or_default();
            entry.sheets.insert(placement.path.clone());
            entry.pads.insert(pad);
        }
    }
    Ok(paths)
}

/// One placed unit at one sheet instance, before delegated pin maps resolve.
struct Placement<'a> {
    reference: &'a str,
    path: String,
    pins: Vec<LibPin>,
    lib: &'a SexpNode,
    footprint: String,
    over: Override<'a>,
    file: &'a Path,
}

fn pin_map_error(path: &Path, error: PinMapError) -> CallToolResult {
    match error {
        PinMapError::Malformed(reason) => {
            malformed_schematic_error(path, format!("{}: {reason}", path.display()))
        }
        PinMapError::Unresolved(reason) => unavailable(reason),
    }
}

// KiCad exports a separate node for each number of a stacked pad. An
// unmapped stacked pin answers with each of those numbers. `exported` counts
// each pad's nodes: KiCad writes one per symbol pin on the pad.
fn verified_pad_pins(paths: PinPaths, exported: &BTreeMap<Pin, usize>) -> anyhow::Result<PadPins> {
    let mut pads = PadPins::new();
    for ((reference, pin), placed) in paths {
        for pad in &placed.pads {
            let mut add = |number: String| {
                let label = if *pad == pin { &number } else { &pin };
                pads.entry((reference.clone(), number.clone()))
                    .or_default()
                    .entry(label.clone())
                    .or_default()
                    .extend(placed.sheets.iter().cloned());
            };
            for part in stacked(pad) {
                match part {
                    Stacked::One(number) => add(number),
                    Stacked::Run(prefix, first, last) => {
                        // One more distinct number than the export guarantees a mismatch.
                        for n in (first..=last).take(exported.len() + 1) {
                            add(format!("{prefix}{n}"));
                        }
                    }
                }
            }
        }
    }
    ensure!(
        exported.len() == pads.len()
            && pads
                .iter()
                .all(|(pad, pins)| exported.get(pad) == Some(&pins.len())),
        "KiCad netlist pad coverage differs from the saved hierarchy and its pin maps; check annotation"
    );
    Ok(pads)
}

struct ProjectNets {
    pads: PadPins,
    nets: BTreeMap<String, BTreeSet<Pin>>,
    no_connect: BTreeSet<String>,
}

fn project_nets(
    xml: &str,
    hierarchy: &SavedHierarchy,
    paths: PinPaths,
) -> anyhow::Result<ProjectNets> {
    let document = roxmltree::Document::parse(xml).context("Invalid KiCad XML netlist")?;
    let tree = document.root_element();
    let instances = hierarchy
        .instances
        .iter()
        .map(|s| (s.path.clone(), hierarchy.files[s.file].path.clone()))
        .collect();
    verify_netlist_sheet_coverage(tree, &instances)?;
    let (_, names) = netlist_partitions(tree, RepeatedPads::WithinNet)?;
    let mut nets = BTreeMap::new();
    for (pins, name) in names {
        ensure!(!name.is_empty(), "KiCad exported an empty net name");
        ensure!(
            nets.insert(name.clone(), pins).is_none(),
            "Repeated KiCad net name {name}"
        );
    }
    let nodes = || tree.descendants().filter(|n| n.has_tag_name("node"));
    let mut exported = BTreeMap::<Pin, usize>::new();
    for node in nodes() {
        let field = |name| node.attribute(name).unwrap_or_default().to_owned();
        *exported.entry((field("ref"), field("pin"))).or_default() += 1;
    }
    let pads = verified_pad_pins(paths, &exported)?;
    let no_connect = nodes()
        .filter(|n| {
            n.attribute("pintype")
                .is_some_and(|s| s.contains("no_connect"))
        })
        .filter_map(|n| n.parent()?.attribute("name"))
        .map(str::to_owned)
        .collect();
    Ok(ProjectNets {
        pads,
        nets,
        no_connect,
    })
}

fn missing(target: String) -> CallToolResult {
    let reason = format!("No {target} in the saved KiCad netlist");
    CallToolResult::error_kind(
        ToolErrorKind::StaleTarget {
            target,
            reason: reason.clone(),
        },
        reason,
    )
}

impl ProjectNets {
    fn row(&self, pad: &Pin, pin: &str) -> Value {
        let paths = &self.pads[pad][pin];
        // A common pin drawn on units on different sheets has no single path.
        let path = (paths.len() == 1).then(|| paths.first().unwrap());
        let mut row = json!({"reference":pad.0, "pin":pin, "sheet_path":path});
        if pin != pad.1 {
            row["pad"] = json!(pad.1);
        }
        row
    }

    fn rows<'a>(&'a self, pads: impl IntoIterator<Item = &'a Pin>) -> Vec<Value> {
        pads.into_iter()
            .flat_map(|pad| self.pads[pad].keys().map(move |pin| self.row(pad, pin)))
            .collect()
    }

    fn net(&self, name: &str) -> Result<(&String, &BTreeSet<Pin>), CallToolResult> {
        if let Some(exact) = self.nets.get_key_value(name) {
            return Ok(exact);
        }
        let matches: Vec<_> = self
            .nets
            .iter()
            .filter(|(net, _)| net.rsplit('/').next() == Some(name))
            .collect();
        match matches.as_slice() {
            [one] => Ok(*one),
            [] => Err(missing(format!("net '{name}'"))),
            _ => Err(CallToolResult::error_kind(
                ToolErrorKind::AmbiguousTarget {
                    target: name.into(),
                    candidates: matches.iter().map(|(net, _)| (*net).clone()).collect(),
                },
                format!("Several project nets match '{name}'; pass a fully qualified net name"),
            )),
        }
    }

    fn answer(&self, query: Query<'_>) -> Result<Value, CallToolResult> {
        match query {
            Query::Pin(reference, number) => {
                let (net, pads, pad) = self
                    .nets
                    .iter()
                    .find_map(|(net, pads)| {
                        pads.iter()
                            .find(|pad| pad.0 == reference && self.pads[*pad].contains_key(number))
                            .map(|pad| (net, pads, pad))
                    })
                    .ok_or_else(|| missing(format!("pin {reference}.{number}")))?;
                let mut answer = self.row(pad, number);
                answer["net"] = json!(net);
                answer["pins"] = json!(self.rows(pads));
                Ok(answer)
            }
            Query::Component(reference) => {
                let mut rows = Vec::new();
                for (net, pads) in &self.nets {
                    for mut row in self.rows(pads.iter().filter(|p| p.0 == reference)) {
                        row["net"] = json!(net);
                        rows.push(row);
                    }
                }
                let first = rows
                    .first()
                    .ok_or_else(|| missing(format!("pins for {reference}")))?;
                Ok(json!({"reference":first["reference"], "pins":rows}))
            }
            Query::Net(name) => {
                let (net, pads) = self.net(name)?;
                Ok(json!({"net":net, "pins":self.rows(pads)}))
            }
            Query::Components(name) => {
                let (net, pads) = self.net(name)?;
                let mut groups = BTreeMap::<_, Vec<_>>::new();
                for pad in pads {
                    groups.entry(&pad.0).or_default().extend(self.rows([pad]));
                }
                let components = groups
                    .into_iter()
                    .map(|(reference, pins)| json!({"reference":reference,"pins":pins}))
                    .collect::<Vec<_>>();
                Ok(json!({"net":net, "components":components}))
            }
            Query::Singles => {
                let mut nets = Vec::new();
                for (net, pads) in &self.nets {
                    if pads.len() == 1 && !self.no_connect.contains(net.as_str()) {
                        let pins = self.rows(pads);
                        nets.push(json!({"net":net, "pin_count":pins.len(), "pins":pins}));
                    }
                }
                Ok(json!({"single_pin_net_count":nets.len(), "nets":nets}))
            }
        }
    }
}
