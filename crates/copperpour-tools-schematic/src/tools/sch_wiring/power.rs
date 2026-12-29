//! Power symbols: add on pins or points, batch banks, stubs, numbering.

use super::connections::add_stub_wire;
use super::routing::RouteGuard;
use super::wires::add_missing_junctions;
use super::wires::cse_wires_to_sexp;
use super::wires::new_wire_junctions;
use super::wires::pins_mid_segment;
use crate::mcp::protocol::CallToolResult;
use crate::tools::sch_connectivity::{COINCIDENT_TOLERANCE as TOLERANCE, schematic_pin_endpoint};
use crate::tools::sch_project_text::{disclose_assumed_ratios, saved_label_ratios};
use crate::tools::{PlacedPins, ToolContext, get_path, require_array, require_f64, require_str};
use copperpour_schematic_editor as cse;
use copperpour_schematic_editor::types::fmt_f64;
use copperpour_sexp::{
    geometry::round6,
    parser::parse_sexp,
    schematic::{
        Wire, extract_lib_pins_for_unit_and_body_style, extract_symbol_instances, extract_wires,
        find_lib_symbol, find_t_junctions, parse_at, pin_endpoint, symbol_geometry_for_instance,
        wire_end_needs_junction,
    },
    text_bounds::{LabelRatios, text_extents},
    writer::read_consistent,
};
use serde_json::json;

/// The number of a designator in the `prefix` series, when it is one.
pub(super) fn number_in_series(designator: &str, prefix: &str) -> Option<u32> {
    let parsed = crate::tools::sch_annotate::parse_designator(designator);
    (parsed.prefix == prefix).then_some(parsed.number).flatten()
}

/// The numbers of a new power symbol's prefix series that the hierarchy it
/// joins already holds, and the numbers it hands out.
///
/// The prefix is the library symbol's, as eeschema takes it when it places
/// one (`SCH_SYMBOL`'s constructor, `eeschema/sch_symbol.cpp:104` in KiCad
/// 10.0.8): `#PWR` for a rail, `#FLG` for `PWR_FLAG`. Annotation numbers each
/// prefix on its own, so a flag neither takes nor skips a `#PWR` number
/// (#110).
///
/// eeschema checks annotation over the whole hierarchy with power symbols
/// included, so a number held on any sheet is held for all of them. Taking
/// the lowest number no symbol uses, rather than counting the power symbols,
/// also avoids re-issuing a live designator after a deletion: drop `#PWR028`
/// from a sheet of 29 and the count is 28, so the next symbol would be handed
/// `#PWR029`, still in use.
#[derive(Clone)]
pub(super) struct PwrNumbering {
    /// The series numbered, such as `#PWR` or `#FLG`.
    prefix: String,
    /// Each project that places the sheet, numbered on its own.
    projects: Vec<ProjectNumbers>,
    /// The other sheet files read for their numbers, and those that could not
    /// be, whose numbers stayed invisible. Reported like `annotate_schematic`.
    consulted: Vec<String>,
    unreadable: Vec<String>,
}

/// One project's record paths, and the numbers it already holds.
#[derive(Clone)]
struct ProjectNumbers {
    instances: crate::tools::ProjectInstances,
    held: std::collections::HashSet<u32>,
    /// The file's instance paths in eeschema's hierarchy order, as it numbers
    /// its pages. The first is the instance whose designator eeschema saves
    /// as the file's `Reference` property.
    hierarchy_order: Vec<String>,
}

/// A project, the path at which it places the sheet, and the designator there.
type InstanceRecord = (String, String, String);

impl PwrNumbering {
    /// The series of `lib_id`, whose definition `sch` must already embed:
    /// this sheet's own designators in it, property and instance records,
    /// plus the project's instance records on every other sheet file of the
    /// hierarchy that owns it (`reserved_on_other_sheets`, as
    /// `annotate_schematic` reads them). In a file KiCad saved the
    /// `Reference` property is one of the instance records, so the records
    /// hold every number. A sheet no project owns is numbered against itself
    /// alone; a file that cannot be read is named in `unreadable`.
    fn for_sheet(
        sch_path: &std::path::Path,
        sch: &cse::Schematic,
        lib_id: &str,
        context: &crate::tools::SheetInstanceContext,
    ) -> Self {
        // Split as eeschema's `GetRefDesPrefix` splits it, trailing digits
        // and `?` dropped. A library symbol with no prefix keeps `#PWR`, the
        // series this tool always used, whose `#` keeps the symbol out of the
        // netlist.
        let prefix = match crate::tools::sch_annotate::parse_designator(
            &cse::library::symbol_metadata(sch, lib_id).reference,
        )
        .prefix
        {
            prefix if prefix.is_empty() => "#PWR".to_owned(),
            prefix => prefix,
        };
        let numbered = |designator: &str| number_in_series(designator, &prefix);
        let mut consulted = Vec::new();
        let mut unreadable = Vec::new();
        let projects = context
            .projects()
            .into_iter()
            .enumerate()
            .map(|(index, instances)| {
                // `projects()` follows `owners`, which a loose sheet has none of.
                let owner = context.owners.get(index);
                let mut numbers = ProjectNumbers::on_sheet(sch, instances, numbered);
                if let Some(owner) = owner {
                    let (seen, missed) = numbers.read_project(owner, sch_path, &prefix);
                    consulted.extend(seen);
                    unreadable.extend(missed);
                }
                numbers
            })
            .collect();
        consulted.sort();
        consulted.dedup();
        unreadable.sort();
        unreadable.dedup();
        Self {
            prefix,
            projects,
            consulted,
            unreadable,
        }
    }

    /// The reply's account of what was read, in `annotate_schematic`'s keys.
    fn disclose(&self, reply: &mut serde_json::Value) {
        reply["other_sheets_consulted"] = json!(self.consulted);
        reply["other_sheets_unreadable"] = json!(self.unreadable);
    }

    /// One number per instance path of each project, and the `Reference`
    /// property eeschema would save for the file from the first project.
    fn issue(&mut self) -> (String, Vec<InstanceRecord>) {
        let mut property = None;
        let mut records = Vec::new();
        for project in &mut self.projects {
            let (reference, issued) = project.issue(&self.prefix);
            property.get_or_insert(reference);
            let name = &project.instances.project_name;
            records.extend(
                issued
                    .into_iter()
                    .map(|(path, reference)| (name.clone(), path, reference)),
            );
        }
        (property.unwrap_or_default(), records)
    }
}

impl ProjectNumbers {
    /// The numbers the project holds on the sheet itself: those of its own
    /// instance records, or of the `Reference` property of a symbol it does not
    /// record. The property of one it does may be another project's number.
    fn on_sheet(
        sch: &cse::Schematic,
        instances: crate::tools::ProjectInstances,
        numbered: impl Fn(&str) -> Option<u32>,
    ) -> Self {
        let mut held = std::collections::HashSet::new();
        for symbol in &sch.symbols {
            let mut recorded = false;
            for instance in symbol.instances() {
                if instance.project.as_deref() == Some(instances.project_name.as_str()) {
                    recorded = true;
                    held.extend(instance.reference.as_deref().and_then(&numbered));
                }
            }
            if !recorded {
                held.extend(symbol.reference().and_then(&numbered));
            }
        }
        Self {
            instances,
            held,
            hierarchy_order: Vec::new(),
        }
    }

    /// Add the numbers of the project's other sheets, and read the page order.
    /// Returns the sheet files read, and those that could not be.
    fn read_project(
        &mut self,
        owner: &crate::tools::SchematicOwnership,
        sch_path: &std::path::Path,
        prefix: &str,
    ) -> (Vec<String>, Vec<String>) {
        let (mut consulted, mut unreadable) = (Vec::new(), Vec::new());
        for top_level in &owner.top_level_sheets {
            let (reserved, seen, missed) = crate::tools::sch_annotate::reserved_on_other_sheets(
                &top_level.schematic,
                sch_path,
                &self.instances.project_name,
            );
            self.held
                .extend(reserved.get(prefix).into_iter().flatten().copied());
            consulted.extend(seen);
            unreadable.extend(missed);
        }
        match crate::tools::sch_hierarchy::load_saved_hierarchy(&owner.root_schematic) {
            Ok(hierarchy) => {
                self.hierarchy_order = hierarchy
                    .instances
                    .iter()
                    .filter(|instance| {
                        crate::tools::same_schematic_document(
                            &hierarchy.files[instance.file].path,
                            sch_path,
                        )
                    })
                    .map(|instance| instance.path.clone())
                    .collect();
            }
            // Without the saved hierarchy there is no page order: the paths
            // are numbered as given, and the file it stopped at is named.
            Err(
                crate::tools::sch_hierarchy::SavedHierarchyError::Missing { path }
                | crate::tools::sch_hierarchy::SavedHierarchyError::Invalid { path, .. },
            ) => unreadable.push(path.display().to_string()),
        }
        (consulted, unreadable)
    }

    /// One number per instance path, each the lowest still free, in
    /// hierarchy order (a path the walk did not see follows, in the order
    /// given); and the `Reference` property eeschema would save for the file.
    fn issue(&mut self, prefix: &str) -> (String, Vec<(String, String)>) {
        let instance_paths = &self.instances.instance_paths;
        let walked = self
            .hierarchy_order
            .iter()
            .filter(|path| instance_paths.contains(path));
        let unseen = instance_paths
            .iter()
            .filter(|path| !self.hierarchy_order.contains(path));
        let ordered: Vec<String> = walked.chain(unseen).cloned().collect();
        let records: Vec<(String, String)> = ordered
            .iter()
            .map(|path| {
                let number = (1u32..).find(|n| !self.held.contains(n)).unwrap_or(1);
                self.held.insert(number);
                (
                    path.clone(),
                    crate::tools::sch_annotate::format_designator(prefix, number),
                )
            })
            .collect();
        let property = records
            .iter()
            .find(|(path, _)| Some(path) == self.hierarchy_order.first())
            .or_else(|| records.first())
            .map(|(_, reference)| reference.clone())
            .unwrap_or_default();
        (property, records)
    }
}

/// Where `add_power_symbol` was asked to put the symbol.
pub(super) enum PowerSelector {
    Point {
        x: f64,
        y: f64,
    },
    Pin {
        reference: String,
        pin_number: String,
    },
}

impl PowerSelector {
    /// Exactly one way in: `reference` + `pin_number`, or `x` + `y`. Mixed or
    /// half-given selectors are refused before the file is read.
    fn from_args(args: &serde_json::Value) -> Result<Self, CallToolResult> {
        const EITHER: &str = "give either 'reference' + 'pin_number' or 'x' + 'y'";
        // A missing half names the other way in; a malformed one keeps the
        // helper's own reason.
        fn text<'a>(args: &'a serde_json::Value, key: &str) -> Result<&'a str, CallToolResult> {
            if args[key].is_null() {
                return Err(crate::tools::invalid_arg(key, EITHER));
            }
            require_str(args, key)
        }
        fn number(args: &serde_json::Value, key: &str) -> Result<f64, CallToolResult> {
            if args[key].is_null() {
                return Err(crate::tools::invalid_arg(key, EITHER));
            }
            require_f64(args, key)
        }
        let given = |key: &str| !args[key].is_null();
        if given("reference") || given("pin_number") {
            if let Some(field) = ["x", "y"].into_iter().find(|key| given(key)) {
                return Err(crate::tools::invalid_arg(
                    field,
                    format!("{EITHER}, not both"),
                ));
            }
            let reference = text(args, "reference")?;
            let pin_number = text(args, "pin_number")?;
            return Ok(Self::Pin {
                reference: reference.to_owned(),
                pin_number: pin_number.to_owned(),
            });
        }
        Ok(Self::Point {
            x: number(args, "x")?,
            y: number(args, "y")?,
        })
    }
}

/// The selector with any named pin resolved against the file.
pub(super) enum PowerSite {
    Point {
        x: f64,
        y: f64,
    },
    /// The pin's endpoint and the direction leading away from its body.
    Pin {
        endpoint: (f64, f64),
        outward: f64,
    },
}

pub(super) const POWER_STUB_MM: f64 = 2.54;

pub(super) fn power_stub_length(
    args: &serde_json::Value,
    allow_zero: bool,
) -> Result<f64, CallToolResult> {
    let length = if args["stub_length"].is_null() {
        POWER_STUB_MM
    } else {
        require_f64(args, "stub_length")?
    };
    if length < 0.0 || (!allow_zero && length == 0.0) {
        let reason = if allow_zero {
            "must be a finite, nonnegative length in mm"
        } else {
            "must be a finite length greater than zero"
        };
        return Err(crate::tools::invalid_arg("stub_length", reason));
    }
    let grid_length = (length / 1.27).round() * 1.27;
    if (length - grid_length).abs() > 1e-6
        || (length > 0.0 && grid_length == 0.0)
        || !(grid_length * 1e6).is_finite()
    {
        return Err(crate::tools::invalid_arg(
            "stub_length",
            "must be a multiple of 1.27 mm",
        ));
    }
    Ok(grid_length)
}

/// The one pin `reference` + `pin_number` names, refused as
/// `add_power_symbol` words it.
pub(super) fn resolve_power_pin(
    pins: &PlacedPins,
    reference: &str,
    pin_number: &str,
) -> Result<crate::tools::NamedPin, CallToolResult> {
    pins.resolve(reference, pin_number).map_err(|refusal| {
        refusal.result(
            "place a power symbol on",
            "Give x + y for the one you mean.",
        )
    })
}

/// The single pin of the power symbol `lib_id` as embedded in `sch`, or `None`
/// when the definition is missing or has other than one pin. A new symbol is
/// placed in unit 1 and body style 1.
pub(super) fn power_symbol_pin(
    sch: &cse::Schematic,
    lib_id: &str,
) -> Option<copperpour_sexp::schematic::LibPin> {
    let embedded = cse::library::embedded_lib_symbol(sch, lib_id)?;
    // Pin parsing lives in copperpour-sexp, which has its own node type.
    let node = parse_sexp(&cse::sexp::writer::write(embedded)).ok()?;
    match extract_lib_pins_for_unit_and_body_style(&node, 1, 1).as_slice() {
        [pin] => Some(pin.clone()),
        _ => None,
    }
}

/// Where a power symbol goes so its pin, not its origin, lands on `point`.
pub(super) fn power_symbol_origin(
    power_pin: &copperpour_sexp::schematic::LibPin,
    point: (f64, f64),
    rotation: f64,
) -> (f64, f64) {
    let (dx, dy) = crate::tools::sch_connectivity::schematic_pin_endpoint(
        power_pin,
        copperpour_sexp::geometry::PinTransform {
            comp_x: 0.0,
            comp_y: 0.0,
            rotation_deg: rotation,
            mirror_x: false,
            mirror_y: false,
        },
    );
    (point.0 - dx, point.1 - dy)
}

/// Choose a rail's default rotation. Only a quarter-turn away from the
/// library direction needs a clearance trial; a half-turn keeps the graphic
/// from pointing back across the part.
pub(crate) fn select_power_symbol_rotation(
    power_pin: &copperpour_sexp::schematic::LibPin,
    outward: f64,
    library_blocked: impl FnOnce() -> anyhow::Result<Option<String>>,
) -> anyhow::Result<(f64, Option<String>)> {
    let facing = copperpour_sexp::schematic::rotation_facing(power_pin, outward);
    match facing {
        0.0 => Ok((0.0, None)),
        180.0 => Ok((
            facing,
            Some("the pin faces against the library direction".into()),
        )),
        _ => match library_blocked()? {
            Some(reason) => Ok((facing, Some(reason))),
            None => Ok((0.0, None)),
        },
    }
}

/// The `power_net` power symbols already on a sheet, by the net each one is on.
pub(super) struct ExistingPower {
    graph: crate::tools::sch_connectivity::NetGraph,
    /// Each symbol's net, pin point and reference.
    symbols: Vec<(crate::tools::sch_connectivity::NetRoot, (f64, f64), String)>,
}

impl ExistingPower {
    fn new(tree: &copperpour_sexp::SexpNode, power_net: &str) -> Self {
        use crate::tools::sch_connectivity::{saved_net_labels, saved_power_labels};
        let mut graph = crate::tools::sch_connectivity::net_graph_for(
            tree,
            &extract_wires(tree),
            &saved_net_labels(tree),
        );
        let instances = extract_symbol_instances(tree);
        let symbols = saved_power_labels(tree)
            .into_iter()
            .filter(|l| l.net == power_net)
            .filter_map(|l| {
                let uuid = l.uuid.as_deref()?;
                let reference = instances
                    .iter()
                    .find(|i| i.uuid.as_deref() == Some(uuid))?
                    .reference
                    .clone();
                Some((graph.root_at(l.x, l.y), (l.x, l.y), reference))
            })
            .collect();
        Self { graph, symbols }
    }

    /// The nearest `power_net` symbol already on the net at `point`. Compared
    /// by net identity, so a symbol reached through a wire counts; every
    /// same-named symbol on the sheet is that net, hence "nearest".
    fn at(&mut self, point: (f64, f64)) -> Option<String> {
        if self.symbols.is_empty() {
            return None;
        }
        let root = self.graph.root_at(point.0, point.1);
        let distance = |(x, y): (f64, f64)| (x - point.0).hypot(y - point.1);
        self.symbols
            .iter()
            .filter(|(r, _, _)| *r == root)
            .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))
            .map(|(_, _, reference)| reference.clone())
    }
}

/// The power symbol to place for `power_net`, and where it came from, as the
/// reply's `lib_id_source` names it: the caller's `lib_id`, else the library
/// symbol of the first power symbol on the sheet with the requested Value and,
/// in body style 1 that a new symbol gets, the pin role, else KiCad's stock
/// `power:<power_net>` (#854). An instance drawn from a sheet-local copy
/// (`lib_name`) is passed over: its `lib_id` names another definition than the
/// one it shows.
fn power_lib_id(
    lib_id: Option<String>,
    tree: &copperpour_sexp::SexpNode,
    power_net: &str,
) -> (String, &'static str) {
    if let Some(lib_id) = lib_id {
        return (lib_id, "argument");
    }
    // The stock PWR_FLAG supplies power without naming the net. Other rail
    // names (including custom names) need a net-naming power input.
    let pin_role = if power_net == "PWR_FLAG" {
        "power_out"
    } else {
        "power_in"
    };
    let lib_symbols = tree
        .find("lib_symbols")
        .map(|node| node.find_all("symbol"))
        .unwrap_or_default();
    extract_symbol_instances(tree)
        .into_iter()
        .find(|instance| {
            instance.value == power_net
                && instance.lib_name.is_none()
                && find_lib_symbol(&lib_symbols, instance).is_some_and(|symbol| {
                    symbol.find("power").is_some()
                        && matches!(
                            extract_lib_pins_for_unit_and_body_style(symbol, 1, 1).as_slice(),
                            [pin] if pin.electrical_type == pin_role
                        )
                })
        })
        .map(|instance| (instance.lib_id, "existing_symbol"))
        .unwrap_or_else(|| (format!("power:{power_net}"), "default"))
}

fn power_symbol_field(lib_id_source: &str) -> &'static str {
    if lib_id_source == "argument" {
        "lib_id"
    } else {
        "power_net"
    }
}

/// Embed `lib_id`'s definition in `sch`. A `lib_id` the caller gave must be
/// a power symbol: anything else would put a part, not a net, on the pin.
fn embed_power_symbol(
    sch_path: &std::path::Path,
    sch: &mut cse::Schematic,
    lib_id: &str,
    lib_id_source: &str,
    operation: &str,
) -> Result<(), CallToolResult> {
    let src = crate::tools::library::KiCadSymbolSource::for_file(sch_path)
        .map_err(|error| error.into_tool_result())?;
    if !cse::library::ensure_lib_symbol(sch, lib_id, &src) {
        return Err(crate::tools::lib_symbol_not_found_error(
            lib_id, &src, operation,
        ));
    }
    if lib_id_source == "argument"
        && cse::library::embedded_lib_symbol(sch, lib_id)
            .and_then(|symbol| symbol.find("power"))
            .is_none()
    {
        return Err(crate::tools::invalid_arg(
            "lib_id",
            format!("'{lib_id}' is not a power symbol: its definition has no (power) flag"),
        ));
    }
    Ok(())
}

/// Add a `power_net` symbol at (x, y), numbered with the next free number of
/// its prefix series (`#PWR`, `#FLG`) for each sheet instance. Returns its
/// reference and the placement the readback is checked against.
#[allow(clippy::too_many_arguments)]
pub(super) fn add_power_symbol_to(
    sch: &mut cse::Schematic,
    context: &crate::tools::SheetInstanceContext,
    numbering: &mut PwrNumbering,
    lib_id: &str,
    power_net: &str,
    x: f64,
    y: f64,
    rotation: f64,
) -> (
    String,
    String,
    crate::tools::sch_components::ComponentTargetUnit,
) {
    // Spelled by the rule `annotate_schematic` uses, which is eeschema's:
    // `#PWR01`, `#PWR010`, `#PWR0100`. `{:03}` put a second spelling of the
    // same number beside every eeschema-numbered symbol (#583).
    let (pwr_ref, records) = numbering.issue();
    let metadata = cse::library::symbol_metadata(sch, lib_id);
    let placement_fields = crate::tools::sch_components::PlacementFields::resolve(
        lib_id,
        &metadata,
        Some(power_net),
        None,
    );

    // Build the Symbol struct
    let mut sym = cse::Symbol::new(lib_id, x, y);
    sym.at.rotation = Some(rotation);
    sym.normalize_orientation();
    sym.unit = 1;
    // The library's exclusions, copied as `place_one_component` copies them.
    sym.exclude_from_sim = metadata.exclude_from_sim;
    sym.in_bom = placement_fields.in_bom;
    sym.on_board = placement_fields.on_board;
    sym.in_pos_files = metadata.in_pos_files;
    sym.uuid = uuid::Uuid::new_v4().to_string();

    // Property (at …) is absolute sheet coords — same as add_schematic_component.
    // Bare Property::new writes no (at); KiCad then defaults to (0,0) and every
    // #PWR piles up in the top-left corner. Each field's visibility is copied
    // from the library, as eeschema does (#853); a library that omits a field
    // falls back to the default a power symbol has always had: Reference
    // hidden, the rest of the metadata fields hidden, Value shown.
    //
    // The library anchors matter most here: GND anchors Value below the
    // graphic but VCC/+5V/+3V3 anchor it above, so one fixed offset cannot
    // suit both (#101).
    let anchors = cse::library::field_anchors(sch, lib_id);
    let t = copperpour_sexp::geometry::PinTransform {
        comp_x: x,
        comp_y: y,
        rotation_deg: rotation,
        mirror_x: false,
        mirror_y: false,
    };
    let (ref_x, ref_y, ref_rot) =
        crate::tools::field_at(anchors.reference_at, crate::tools::FALLBACK_REFERENCE_AT, t);
    let (val_x, val_y, val_rot) =
        crate::tools::field_at(anchors.value_at, crate::tools::FALLBACK_VALUE_AT, t);
    let positioned = crate::tools::positioned_property;
    let centred = cse::library::FieldJustify::default();
    let hidden_in_library = |name: &str, default: bool| {
        cse::library::field_hidden(sch, lib_id, name).unwrap_or(default)
    };
    sym.properties.push(positioned(
        "Reference",
        &pwr_ref,
        ref_x,
        ref_y,
        ref_rot,
        hidden_in_library("Reference", true),
        anchors.reference_justify,
    ));
    sym.properties.push(positioned(
        "Value",
        &placement_fields.value,
        val_x,
        val_y,
        val_rot,
        hidden_in_library("Value", false),
        anchors.value_justify,
    ));
    sym.properties.push(positioned(
        "Footprint",
        &placement_fields.footprint,
        x,
        y,
        0.0,
        hidden_in_library("Footprint", true),
        centred,
    ));
    sym.properties.push(positioned(
        "Datasheet",
        &metadata.datasheet,
        x,
        y,
        0.0,
        hidden_in_library("Datasheet", true),
        centred,
    ));
    sym.properties.push(positioned(
        "Description",
        &metadata.description,
        x,
        y,
        0.0,
        hidden_in_library("Description", true),
        centred,
    ));

    // Instance entry, keyed to the root sheet UUID like eeschema writes it —
    // without a resolvable "/<root-uuid>" path KiCAD's netlister drops the
    // symbol from net formation.
    for (project_name, instance_path, reference) in &records {
        sym.set_instance_path(project_name, instance_path, reference, 1);
    }

    let uuid = sym.uuid.clone();
    let placement = crate::tools::sch_components::ComponentTargetUnit::placement(
        &uuid,
        context,
        lib_id,
        x,
        y,
        rotation,
        // add_power_symbol takes no mirror; a power symbol is placed upright
        // and the readback asserts nothing put a reflection on it.
        None,
        &pwr_ref,
        &placement_fields,
        1,
    )
    .with_instance_references(records.iter().map(|(.., reference)| reference.as_str()));
    sch.add_symbol(sym);
    (pwr_ref, uuid, placement)
}

pub(super) struct PinPowerPlacement {
    segment: Option<Segment>,
    wire_uuid: Option<String>,
    orientation_reason: Option<String>,
    automatic: bool,
}

impl PinPowerPlacement {
    fn disclose(
        &self,
        observed: &mut serde_json::Value,
        before: &copperpour_sexp::SexpNode,
        tree: &copperpour_sexp::SexpNode,
        ratios: LabelRatios,
    ) -> Result<(), String> {
        let wires = extract_wires(tree);
        let wire = match (&self.wire_uuid, self.segment) {
            (Some(uuid), Some((a, b))) => {
                Some(observed_power_wire(&wires, uuid, a, b).ok_or_else(|| {
                    format!("stub wire {uuid} was not read back at its planned endpoints")
                })?)
            }
            _ => None,
        };
        observed["wire"] = match wire {
            Some(w) => json!({"x1": w.x1, "y1": w.y1, "x2": w.x2, "y2": w.y2, "uuid": w.uuid}),
            None => serde_json::Value::Null,
        };
        let rotation = observed["rotation"]
            .as_f64()
            .ok_or_else(|| "the saved power symbol's rotation could not be read".to_string())?;
        observed["orientation"] = json!(match rotation.rem_euclid(360.0) {
            0.0 => "library",
            180.0 => "inverted",
            _ => "sideways",
        });
        if let Some(reason) = &self.orientation_reason {
            observed["orientation_reason"] = json!(reason);
        }
        let uuid = observed["uuid"]
            .as_str()
            .ok_or_else(|| "the saved power symbol's UUID could not be read".to_string())?;
        let mut changed = vec![uuid];
        changed.extend(self.wire_uuid.as_deref());
        let report =
            crate::tools::sch_analysis::added_clearance_findings(before, tree, &changed, ratios);
        let mut findings = report.findings;
        if let Some((anchor, _)) = self.segment {
            for crossing in power_corridor_crossings(before, tree, uuid, anchor) {
                if self.automatic {
                    let reason = crossing["message"]
                        .as_str()
                        .expect("corridor has a message");
                    let previous = observed["orientation_reason"].as_str();
                    observed["orientation_reason"] = json!(match previous {
                        Some(previous) => format!("{previous}; {reason}"),
                        None => reason.to_owned(),
                    });
                }
                findings.push(crossing);
            }
        }
        observed["text_overlaps"] = json!(findings);
        observed["bounds_unresolved"] = json!(report.bounds_unresolved);
        Ok(())
    }
}

pub(super) fn observed_power_wire<'a>(
    wires: &'a [Wire],
    uuid: &str,
    (x1, y1): (f64, f64),
    (x2, y2): (f64, f64),
) -> Option<&'a Wire> {
    use copperpour_sexp::geometry::points_coincident;
    wires.iter().find(|w| {
        w.uuid.as_deref() == Some(uuid)
            && points_coincident(w.x1, w.y1, x1, y1, TOLERANCE)
            && points_coincident(w.x2, w.y2, x2, y2, TOLERANCE)
    })
}

pub(super) fn power_corridor_crossings(
    before: &copperpour_sexp::SexpNode,
    tree: &copperpour_sexp::SexpNode,
    symbol_uuid: &str,
    anchor: (f64, f64),
) -> Vec<serde_json::Value> {
    use copperpour_sexp::geometry::{point_on_segment, points_coincident};
    use copperpour_sexp::schematic::{
        PinSegment, SymbolBounds, SymbolGeometry, pin_outward_direction,
    };
    use copperpour_sexp::text_bounds::TextOwner;

    let Some(instance) = extract_symbol_instances(tree)
        .into_iter()
        .find(|i| i.uuid.as_deref() == Some(symbol_uuid))
    else {
        return Vec::new();
    };
    let Some(lib) = tree.find("lib_symbols") else {
        return Vec::new();
    };
    let Some(geometry) = find_lib_symbol(&lib.find_all("symbol"), &instance)
        .and_then(|lib| symbol_geometry_for_instance(lib, &instance))
    else {
        return Vec::new();
    };
    // Only the symbol's Value is read, and the ratios move no field.
    let texts = text_extents(tree, LabelRatios::default());
    let value = texts.iter().find(|text| {
        matches!(&text.owner, TextOwner::Field { field, symbol_uuid: uuid, .. }
            if uuid.as_deref() == Some(symbol_uuid) && field == "Value")
    });
    // Planned batch wires do not consume a corridor before their symbols
    // have had an orientation trial.
    let wires = extract_wires(before);
    let no_connects = copperpour_sexp::schematic::extract_no_connects(tree);
    let mut crossings = Vec::new();
    for (other, pins) in crate::tools::drawn_symbol_pin_inventory(tree)
        .into_iter()
        .flatten()
    {
        if other.uuid.as_deref() == Some(symbol_uuid)
            || crate::tools::is_power_symbol_reference(&other.reference)
        {
            continue;
        }
        for (pin, transform) in pins {
            let tip = pin_endpoint(&pin, transform);
            let near = |(x, y)| points_coincident(tip.0, tip.1, x, y, TOLERANCE);
            let dir =
                crate::tools::stub_direction("auto", Some(pin_outward_direction(&pin, transform)));
            let end = dir.end(tip, POWER_STUB_MM);
            if pin.hidden
                || near(anchor)
                || wires.iter().any(|wire| {
                    point_on_segment(tip.0, tip.1, wire.x1, wire.y1, wire.x2, wire.y2, TOLERANCE)
                        && wire.ends().into_iter().any(|(x, y)| {
                            !near((x, y))
                                && if tip.0 == end.0 {
                                    (x - tip.0).abs() <= TOLERANCE
                                        && (y - tip.1).signum() == (end.1 - tip.1).signum()
                                } else {
                                    (y - tip.1).abs() <= TOLERANCE
                                        && (x - tip.0).signum() == (end.0 - tip.0).signum()
                                }
                        })
                })
                || no_connects.iter().copied().any(near)
            {
                continue;
            }
            let corridor = SymbolGeometry {
                body: None,
                pins: vec![PinSegment { tip, root: end }],
            };
            let bounds = SymbolBounds {
                min_x: tip.0.min(end.0),
                min_y: tip.1.min(end.1),
                max_x: tip.0.max(end.0),
                max_y: tip.1.max(end.1),
            };
            // The future symbol sits at the far endpoint, so touching it
            // with an edge of this graphic is enough to rule out this rotation.
            if geometry.body.is_some_and(|body| !body.separated(bounds))
                || geometry.collides(&corridor)
                || value.is_some_and(|text| text.compared.segment_enters(tip, end))
            {
                crossings.push(json!({
                    "type": "pin_stub_corridor_overlap",
                    "a": {"kind": "symbol", "reference": instance.reference, "symbol_uuid": symbol_uuid},
                    "b": {"kind": "pin_stub_corridor", "reference": other.reference, "unit": other.unit,
                          "symbol_uuid": other.uuid, "pin_number": pin.number,
                          "x1": round6(tip.0), "y1": round6(tip.1), "x2": end.0, "y2": end.1},
                    "message": format!("the power symbol crosses the stub corridor of {} pin {}", other.reference, pin.number)
                }));
            }
        }
    }
    crossings
}

/// Why a candidate library-facing power symbol fails the clearance rule.
/// The caller supplies the parsed candidate, including the new or moved
/// symbol at its proposed origin, with the final wiring already present.
pub(crate) fn library_power_clearance_reason(
    before: &copperpour_sexp::SexpNode,
    candidate: &copperpour_sexp::SexpNode,
    symbol_uuid: &str,
    source_pin: (f64, f64),
    ratios: LabelRatios,
) -> Option<String> {
    if let Some(crossing) =
        power_corridor_crossings(before, candidate, symbol_uuid, source_pin).first()
    {
        return crossing["message"].as_str().map(str::to_owned);
    }
    let report = crate::tools::sch_analysis::added_clearance_findings(
        before,
        candidate,
        &[symbol_uuid],
        ratios,
    );
    report.findings.first().map(|finding| {
        format!(
            "the library direction would leave a {}",
            finding["type"].as_str().unwrap_or("collision")
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn add_power_on_pin(
    sch: &mut cse::Schematic,
    context: &crate::tools::SheetInstanceContext,
    numbering: &mut PwrNumbering,
    power_net: &str,
    lib_id: &str,
    power_pin: &copperpour_sexp::schematic::LibPin,
    endpoint: (f64, f64),
    outward: f64,
    wire: Option<(Segment, String)>,
    requested_rotation: Option<f64>,
    before: &copperpour_sexp::SexpNode,
    ratios: LabelRatios,
) -> anyhow::Result<(
    String,
    crate::tools::sch_components::ComponentTargetUnit,
    PinPowerPlacement,
)> {
    let (segment, wire_uuid) =
        wire.map_or((None, None), |(segment, uuid)| (Some(segment), Some(uuid)));
    let point = segment.map_or(endpoint, |(_, end)| end);
    let (rotation, orientation_reason) = if let Some(rotation) = requested_rotation {
        (rotation, None)
    } else if segment.is_none() {
        let rotation = copperpour_sexp::schematic::rotation_facing(power_pin, outward);
        (
            rotation,
            (rotation != 0.0).then(|| "stub_length 0 keeps the on-tip orientation".into()),
        )
    } else {
        select_power_symbol_rotation(power_pin, outward, || {
            let (x, y) = power_symbol_origin(power_pin, point, 0.0);
            let (_, trial_uuid, _) = add_power_symbol_to(
                sch,
                context,
                &mut numbering.clone(),
                lib_id,
                power_net,
                x,
                y,
                0.0,
            );
            let candidate = sch.to_source();
            sch.symbols.remove_by_uuid(&trial_uuid);
            let tree = parse_sexp(&candidate)?;
            Ok(library_power_clearance_reason(
                before,
                &tree,
                &trial_uuid,
                endpoint,
                ratios,
            ))
        })?
    };
    let (x, y) = power_symbol_origin(power_pin, point, rotation);
    let (reference, _, placement) =
        add_power_symbol_to(sch, context, numbering, lib_id, power_net, x, y, rotation);
    Ok((
        reference,
        placement,
        PinPowerPlacement {
            segment,
            wire_uuid,
            orientation_reason,
            automatic: requested_rotation.is_none(),
        },
    ))
}

pub(super) fn checked_power_stub(
    obstacles: &PowerObstacles,
    endpoint: (f64, f64),
    outward: f64,
    length: f64,
) -> Result<Segment, Vec<String>> {
    let dir = crate::tools::stub_direction("auto", Some(outward));
    let stub = (endpoint, dir.end(endpoint, length));
    if let Some(reason) = obstacles.blocking(&[stub], &[endpoint]) {
        return Err(vec![reason]);
    }
    Ok(stub)
}

/// What to do instead of a refused stub, for a pin whose net is already wired.
const PLACE_ON_WIRE: &str = "If the net already has a wire, call add_power_symbol with x and y \
     at a free point on that wire.";

pub(super) fn power_stub_blocked(operation: &str, reasons: Vec<String>) -> CallToolResult {
    let message = format!(
        "{operation} could not add an outward power stub: {}. {PLACE_ON_WIRE}",
        reasons.join("; ")
    );
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::PlanBlocked {
            operation: operation.into(),
            reasons,
        },
        message,
    )
}

pub async fn handle_add_power_symbol(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let power_net = match require_str(args, "power_net") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let lib_id = match crate::tools::opt_string(args, "lib_id") {
        Ok(lib_id) => lib_id,
        Err(e) => return Ok(e),
    };
    let selector = match PowerSelector::from_args(args) {
        Ok(selector) => selector,
        Err(e) => return Ok(e),
    };
    let requested_rotation = if args["rotation"].is_null() {
        None
    } else {
        match crate::tools::symbol_rotation_arg(&args["rotation"], "rotation") {
            Ok(rotation) => Some(rotation),
            Err(error) => return Ok(error),
        }
    };
    let length = match selector {
        PowerSelector::Pin { .. } => match power_stub_length(args, true) {
            Ok(length) => length,
            Err(error) => return Ok(error),
        },
        PowerSelector::Point { .. }
            if !args["stub_length"].is_null() && args["stub_length"].as_f64() != Some(0.0) =>
        {
            return Ok(crate::tools::invalid_arg(
                "stub_length",
                "a nonzero stub length requires a named pin",
            ));
        }
        PowerSelector::Point { .. } => 0.0,
    };

    // One read serves both the pin lookup and the edit, so the pin cannot
    // come from a revision other than the one the write is checked against.
    let (_content, tree, mut sch) = match crate::tools::load_schematic_or_refusal(&sch_path)? {
        Ok(loaded) => loaded,
        Err(refusal) => return Ok(refusal),
    };
    let (lib_id, lib_id_source) = power_lib_id(lib_id, &tree, &power_net);
    let mut pin_obstacles = None;
    let site = match selector {
        PowerSelector::Point { x, y } => PowerSite::Point { x, y },
        PowerSelector::Pin {
            reference,
            pin_number,
        } => {
            let placed = if length == 0.0 {
                PlacedPins::new(&tree)
            } else {
                let (obstacles, placed) = PowerObstacles::with_drawn_pins(&tree);
                if obstacles.pin_geometry_unresolved(&reference) {
                    return Ok(power_stub_blocked(
                        "add_power_symbol",
                        obstacles.unresolved_pin_reason().into_iter().collect(),
                    ));
                }
                pin_obstacles = Some(obstacles);
                placed
            };
            let site = match resolve_power_pin(&placed, &reference, &pin_number) {
                Ok(pin) => PowerSite::Pin {
                    endpoint: schematic_pin_endpoint(&pin.pin, pin.t),
                    outward: pin.outward(),
                },
                Err(e) => return Ok(e),
            };
            // A pin already on this rail needs no second symbol; on a stacked
            // pin it would hide exactly behind the first (#856).
            if let PowerSite::Pin { endpoint, .. } = site
                && let Some(existing) = ExistingPower::new(&tree, &power_net).at(endpoint)
            {
                return Ok(CallToolResult::json(&json!({
                    "already_connected": true,
                    "power_net": power_net,
                    "existing_reference": existing,
                    "x": round6(endpoint.0),
                    "y": round6(endpoint.1),
                })));
            }
            site
        }
    };
    let context = match crate::tools::sheet_instance_context(&sch_path, &mut sch) {
        Ok(context) => context,
        Err(error) => return Ok(error.into_tool_result()),
    };
    if let Err(error) = crate::tools::validate_sheet_instance_state(&sch_path, &sch, &context) {
        return Ok(error.into_tool_result());
    }

    if let Err(refusal) = embed_power_symbol(
        &sch_path,
        &mut sch,
        &lib_id,
        lib_id_source,
        "add_power_symbol",
    ) {
        return Ok(refusal);
    }
    let (ratios, text_ratios) = saved_label_ratios(&sch_path);
    let mut numbering = PwrNumbering::for_sheet(&sch_path, &sch, &lib_id, &context);
    let (pwr_ref, placement, pin_placement) = match site {
        // Snap like `place_one_component` does for the other two placers. Wires
        // and labels are snapped to this grid, so a power symbol left off it
        // cannot be reached by them: ERC reports the endpoint off grid and the
        // pin unconnected (#662). Everything below, including the bound
        // placement intent the readback is checked against, uses the snapped
        // point.
        PowerSite::Point { x, y } => {
            let (x, y) = copperpour_sexp::geometry::snap_point(x, y, 1.27);
            let (reference, _, placement) = add_power_symbol_to(
                &mut sch,
                &context,
                &mut numbering,
                &lib_id,
                &power_net,
                x,
                y,
                requested_rotation.unwrap_or(0.0),
            );
            (reference, placement, None)
        }
        // Not snapped: the pin is where its symbol put it, and a snapped
        // symbol would miss an off-grid pin.
        PowerSite::Pin { endpoint, outward } => {
            let Some(power_pin) = power_symbol_pin(&sch, &lib_id) else {
                return Ok(crate::tools::invalid_arg(
                    power_symbol_field(lib_id_source),
                    format!("'{lib_id}' does not have exactly one pin; give x + y instead"),
                ));
            };
            let segment = if length == 0.0 {
                None
            } else {
                let obstacles = pin_obstacles
                    .as_ref()
                    .expect("a positive-length stub uses the drawn pin inventory");
                match checked_power_stub(obstacles, endpoint, outward, length) {
                    Ok(segment) => Some(segment),
                    Err(reasons) => return Ok(power_stub_blocked("add_power_symbol", reasons)),
                }
            };
            let wire = segment.map(|stub @ ((x1, y1), (x2, y2))| {
                (stub, sch.add_wire(x1, y1, x2, y2).uuid.clone())
            });
            let (reference, placement, pin) = add_power_on_pin(
                &mut sch,
                &context,
                &mut numbering,
                &power_net,
                &lib_id,
                &power_pin,
                endpoint,
                outward,
                wire,
                requested_rotation,
                &tree,
                ratios,
            )?;
            (reference, placement, Some(pin))
        }
    };
    let segment = pin_placement.as_ref().and_then(|pin| pin.segment);
    let mut stub_junctions = Vec::new();
    if let Some((start, end)) = segment {
        let exits = power_junction_exits(&tree);
        for (x, y) in new_wire_junctions(&cse_wires_to_sexp(&sch), &exits, start, end) {
            if add_missing_junctions(&mut sch, &[(x, y)]) != 0 {
                stub_junctions.push((x, y));
            }
        }
        let guard = RouteGuard::for_power(&tree, start, &[], &power_net);
        if let Some(reason) = guard.refusal("power stub", &sch.to_source())? {
            return Ok(power_stub_blocked("add_power_symbol", vec![reason]));
        }
    } else if pin_placement.is_some() {
        let at = match site {
            PowerSite::Pin { endpoint, .. } => endpoint,
            PowerSite::Point { .. } => unreachable!(),
        };
        if extract_wires(&tree)
            .iter()
            .any(|w| !pins_mid_segment(&[at], w.x1, w.y1, w.x2, w.y2).is_empty())
            && add_missing_junctions(&mut sch, &[at]) != 0
        {
            stub_junctions.push(at);
        }
    }
    sch.overwrite()?;

    // A power pin landing mid-segment on an existing wire needs a junction
    // dot, or KiCad ERC reports it as not connected.
    let junctions_added = if pin_placement.is_some() {
        stub_junctions
    } else {
        match crate::tools::add_pin_midwire_junctions(&sch_path, &pwr_ref) {
            Ok(junctions) => junctions,
            Err(error) if crate::tools::readback_mismatch_path(&error).is_some() => {
                return Err(error);
            }
            Err(error) => {
                return Ok(crate::tools::mutation_outcome_uncertain(
                    &sch_path,
                    "add_power_symbol",
                    format!("post-write junction processing failed: {error}"),
                ));
            }
        }
    };
    let uncertain = |reason: String| {
        crate::tools::mutation_outcome_uncertain(&sch_path, "add_power_symbol", reason)
    };
    #[cfg(test)]
    power_orientation_tests::run_before_power_readback(&sch_path);
    let committed_source = match read_consistent(&sch_path) {
        Ok(source) => source,
        Err(error) => {
            return Ok(uncertain(format!(
                "saved schematic could not be read: {error}"
            )));
        }
    };
    let committed = match cse::Schematic::from_source(&sch_path, committed_source.as_str()) {
        Ok(committed) => committed,
        Err(error) => {
            return Ok(uncertain(format!(
                "saved schematic could not be loaded: {error}"
            )));
        }
    };
    let mut observed = match crate::tools::sch_components::placed_component_readback(
        &sch_path, &committed, &placement, &context,
    ) {
        Ok(result) => result,
        Err(error) => {
            return Ok(uncertain(format!(
                "saved power symbol readback failed: {}",
                crate::tools::sch_batch::error_text(&error)
            )));
        }
    };
    if !crate::tools::sch_components::wants_verbose(args) {
        let mut compact = crate::tools::sch_components::compact_placement(&observed);
        compact["schematic"] = observed["schematic"].clone();
        observed = compact;
    }
    observed["added_power"] = observed["value"].clone();
    observed["lib_id_source"] = json!(lib_id_source);
    numbering.disclose(&mut observed);
    observed["junctions_added"] = json!(
        junctions_added
            .iter()
            .map(|(x, y)| json!({"x": x, "y": y}))
            .collect::<Vec<_>>()
    );
    let committed_tree = match parse_sexp(&committed_source) {
        Ok(committed_tree) => committed_tree,
        Err(error) => {
            return Ok(uncertain(format!(
                "saved schematic could not be parsed: {error}"
            )));
        }
    };
    if let Some(pin) = pin_placement {
        let saved_dots = copperpour_sexp::schematic::extract_junctions(&committed_tree);
        if junctions_added.iter().any(|at| !saved_dots.contains(at)) {
            return Ok(uncertain(
                "a new junction was not found in the saved file".to_string(),
            ));
        }
        if let Err(reason) = pin.disclose(&mut observed, &tree, &committed_tree, ratios) {
            return Ok(uncertain(reason));
        }
    } else {
        let report = crate::tools::sch_analysis::added_clearance_findings(
            &tree,
            &committed_tree,
            &[placement.uuid.as_str()],
            ratios,
        );
        observed["text_overlaps"] = json!(report.findings);
        observed["bounds_unresolved"] = json!(report.bounds_unresolved);
    }
    let merged_nets = crate::tools::sch_connectivity::newly_merged_nets(&tree, &committed_tree);
    if !merged_nets.is_empty() {
        observed["merged_nets"] = json!(merged_nets);
    }
    disclose_assumed_ratios(&mut observed, &text_ratios);

    Ok(CallToolResult::json(&observed))
}

/// One endpoint `batch_add_power_symbol` powers: every requested pin that ends
/// there, and the direction leading away from their body.
#[derive(Debug, Clone)]
pub(super) struct PowerPoint {
    pins: Vec<(String, String)>,
    endpoint: (f64, f64),
    outward: f64,
    rotation_requests: Vec<usize>,
    rotation: Option<f64>,
}

impl PowerPoint {
    /// Distance along the outward axis, and across it.
    fn depth_and_cross(&self) -> (f64, f64) {
        let (x, y) = self.endpoint;
        if self.outward == 0.0 || self.outward == 180.0 {
            (x, y)
        } else {
            (y, x)
        }
    }

    fn pins_json(&self) -> serde_json::Value {
        json!(
            self.pins
                .iter()
                .map(|(r, n)| json!({"reference": r, "pin_number": n}))
                .collect::<Vec<_>>()
        )
    }
}

/// Check agreement at an unjoined point. Only a stub that will be drawn uses
/// the angle, so only that case requires quarter turns.
pub(super) fn power_rotation_agreement(
    point: &PowerPoint,
    requested: &[serde_json::Value],
    will_draw: bool,
) -> Result<Option<f64>, CallToolResult> {
    let rotations = point
        .rotation_requests
        .iter()
        .map(|&index| {
            let value = &requested[index]["rotation"];
            let rotation = if will_draw {
                crate::tools::symbol_rotation_arg(value, &format!("pins[{index}].rotation"))?
            } else {
                // Already checked when the request was read. Keep the old
                // stacked-pin conflict check even if the stub is blocked.
                value
                    .as_f64()
                    .expect("validated rotation")
                    .rem_euclid(360.0)
            };
            Ok((index, rotation))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let Some(&(_, first)) = rotations.first() else {
        return Ok(None);
    };
    if let Some(&(index, _)) = rotations.iter().find(|&&(_, rotation)| rotation != first) {
        return Err(crate::tools::invalid_arg(
            &format!("pins[{index}].rotation"),
            "stacked pins sharing a power symbol must agree on rotation",
        ));
    }
    Ok(Some(first))
}

/// Split points into rows that can share one bar: same outward direction, same
/// approximate depth, and no gap wider than `max_gap` between neighbours. Order follows the
/// first point of each row, and each row runs along its cross axis.
pub(super) fn group_power_points(points: Vec<PowerPoint>, max_gap: f64) -> Vec<Vec<PowerPoint>> {
    let tol = 0.01;
    let mut rows: Vec<Vec<PowerPoint>> = Vec::new();
    for point in points {
        let (depth, _) = point.depth_and_cross();
        match rows.iter_mut().find(|row| {
            row[0].outward == point.outward && (row[0].depth_and_cross().0 - depth).abs() <= tol
        }) {
            Some(row) => row.push(point),
            None => rows.push(vec![point]),
        }
    }
    let mut groups = Vec::new();
    for mut row in rows {
        row.sort_by(|a, b| a.depth_and_cross().1.total_cmp(&b.depth_and_cross().1));
        let mut current: Vec<PowerPoint> = Vec::new();
        for point in row {
            if let Some(last) = current.last()
                && point.depth_and_cross().1 - last.depth_and_cross().1 > max_gap + tol
            {
                groups.push(std::mem::take(&mut current));
            }
            current.push(point);
        }
        groups.push(current);
    }
    groups
}

pub(super) type Segment = ((f64, f64), (f64, f64));

/// The wires joining a group and where its one power pin goes: a stub out of
/// each pin, a bar across the stub ends, and the symbol on the middle stub's end.
pub(super) fn power_bar(group: &[PowerPoint], stub_length: f64) -> (Vec<Segment>, (f64, f64)) {
    let dir = crate::tools::stub_direction("auto", Some(group[0].outward));
    let ends: Vec<(f64, f64)> = group
        .iter()
        .map(|p| {
            let (x, y) = dir.end(p.endpoint, stub_length);
            (round6(x), round6(y))
        })
        .collect();
    let mut wires: Vec<Segment> = group
        .iter()
        .zip(&ends)
        .map(|(p, e)| (p.endpoint, *e))
        .collect();
    wires.push((ends[0], ends[ends.len() - 1]));
    (wires, ends[(ends.len() - 1) / 2])
}

/// Everything already on the sheet that a new wire must not touch.
pub(super) struct PowerObstacles {
    points: Vec<((f64, f64), &'static str)>,
    wires: Vec<Segment>,
    junctions: Vec<(f64, f64)>,
    unresolved_pins: Vec<String>,
}

impl PowerObstacles {
    fn with_drawn_pins(tree: &copperpour_sexp::SexpNode) -> (Self, PlacedPins) {
        use copperpour_sexp::schematic as ks;
        let (pins, unresolved_pins) = crate::tools::sch_pin_contacts::clearance_pin_inventory(tree);
        let mut points: Vec<_> = pins
            .iter()
            .flat_map(|(_, pins)| {
                pins.iter().map(|(pin, t)| {
                    (
                        crate::tools::sch_connectivity::schematic_pin_endpoint(pin, *t),
                        "pin",
                    )
                })
            })
            .collect();
        points.extend(
            ks::extract_labels(tree)
                .into_iter()
                .map(|l| ((l.x, l.y), "label")),
        );
        points.extend(
            ["netclass_flag", "directive_label"]
                .into_iter()
                .flat_map(|tag| {
                    tree.find_all(tag).into_iter().filter_map(|node| {
                        parse_at(node).map(|(x, y, _)| ((x, y), "directive label"))
                    })
                }),
        );
        let junctions = ks::extract_junctions(tree);
        points.extend(junctions.iter().copied().map(|p| (p, "junction")));
        points.extend(
            ks::extract_no_connects(tree)
                .into_iter()
                .map(|p| (p, "no-connect flag")),
        );
        points.extend(
            ks::extract_sheet_pins(tree)
                .into_iter()
                .map(|p| (p, "sheet pin")),
        );
        let wires = extract_wires(tree)
            .into_iter()
            .chain(ks::extract_buses(tree))
            .map(|w| ((w.x1, w.y1), (w.x2, w.y2)))
            .collect();
        let obstacles = Self {
            points,
            wires,
            junctions,
            unresolved_pins,
        };
        (obstacles, PlacedPins::from_drawn(pins))
    }

    fn pin_geometry_unresolved(&self, reference: &str) -> bool {
        self.unresolved_pins.iter().any(|name| name == reference)
    }

    fn unresolved_pin_reason(&self) -> Option<String> {
        (!self.unresolved_pins.is_empty()).then(|| {
            format!(
                "cannot check what the stub would touch: unresolved pin geometry for {}. \
             Repair the embedded symbol definitions, or use add_power_symbol with \
             stub_length: 0 on a resolved pin to place on the tip without adding a wire",
                self.unresolved_pins.join(", ")
            )
        })
    }

    /// Why `segments` cannot be drawn, or `None` when they touch nothing but
    /// the group's own pin endpoints.
    fn blocking(&self, segments: &[Segment], own: &[(f64, f64)]) -> Option<String> {
        use copperpour_sexp::geometry::{point_on_segment, points_coincident};
        if let Some(reason) = self.unresolved_pin_reason() {
            return Some(reason);
        }
        let tol = 0.01;
        let is_own = |p: (f64, f64)| {
            own.iter()
                .any(|o| (round6(o.0), round6(o.1)) == (round6(p.0), round6(p.1)))
        };
        let on =
            |p: (f64, f64), (a, b): Segment| point_on_segment(p.0, p.1, a.0, a.1, b.0, b.1, tol);
        let at = |p: (f64, f64)| format!("({}, {})", fmt_f64(p.0), fmt_f64(p.1));
        for &segment in segments {
            if let Some((p, kind)) = self
                .points
                .iter()
                .find(|(p, _)| on(*p, segment) && !is_own(*p))
            {
                return Some(format!("a wire would touch a {kind} at {}", at(*p)));
            }
            for &wire in &self.wires {
                let at_endpoint = |p: (f64, f64)| {
                    [wire.0, wire.1]
                        .into_iter()
                        .any(|end| points_coincident(p.0, p.1, end.0, end.1, tol))
                };
                let already_bound = |p: (f64, f64)| {
                    is_own(p)
                        && (at_endpoint(p)
                            || self
                                .junctions
                                .iter()
                                .any(|j| points_coincident(p.0, p.1, j.0, j.1, tol)))
                };
                let ((ax, ay), (bx, _)) = segment;
                let ((cx, cy), (dx, dy)) = wire;
                let (delta, offset) = if ax == bx {
                    (dx - cx, ax - cx)
                } else {
                    (dy - cy, ay - cy)
                };
                let crossing = (delta.abs() > 1e-6)
                    .then(|| {
                        let t = offset / delta;
                        (t, (cx + t * (dx - cx), cy + t * (dy - cy)))
                    })
                    .filter(|(t, p)| (0.0..=1.0).contains(t) && on(*p, segment))
                    .map(|(_, p)| p);
                let touch = [segment.0, segment.1]
                    .into_iter()
                    .find(|p| on(*p, wire) && !already_bound(*p))
                    .or_else(|| {
                        [wire.0, wire.1]
                            .into_iter()
                            .find(|p| on(*p, segment) && !is_own(*p))
                    })
                    .or_else(|| crossing.filter(|p| !already_bound(*p)));
                if let Some(p) = touch {
                    return Some(format!("a wire would touch an existing wire at {}", at(p)));
                }
            }
        }
        None
    }
}

/// One power symbol the batch will place, and the points it serves.
pub(super) struct PlannedPower {
    points: Vec<PowerPoint>,
    pin_at: (f64, f64),
    outward: f64,
    wires: Vec<Segment>,
    not_joined_reason: Option<String>,
}

pub(super) fn power_junction_exits(tree: &copperpour_sexp::SexpNode) -> Vec<(f64, f64)> {
    use crate::tools::sch_connectivity::{COINCIDENT_TOLERANCE, bus_entry_wire_ends};
    use copperpour_sexp::schematic::{extract_buses, extract_sheet_pins};
    crate::tools::junction_exits(
        &crate::tools::sch_pin_contacts::clearance_pin_inventory(tree).0,
        extract_sheet_pins(tree),
        bus_entry_wire_ends(tree, &extract_buses(tree), COINCIDENT_TOLERANCE),
    )
}

pub(super) fn power_wires_refusal(
    tree: &copperpour_sexp::SexpNode,
    sch: &cse::Schematic,
    segments: &[Segment],
    sources: &[(f64, f64)],
    power_net: &str,
) -> anyhow::Result<Option<String>> {
    let mut candidate = cse::Schematic::from_source(sch.filepath(), sch.to_source())?;
    let exits = power_junction_exits(tree);
    for &((x1, y1), (x2, y2)) in segments {
        add_stub_wire(&mut candidate, &exits, (x1, y1), (x2, y2));
    }
    RouteGuard::for_power(tree, sources[0], &sources[1..], power_net)
        .refusal("power wiring", &candidate.to_source())
}

pub(crate) async fn handle_batch_add_power_symbol(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    use copperpour_sexp::geometry::{point_on_segment, points_coincident};
    let sch_path = get_path(args, "schematic")?;
    let power_net = match require_str(args, "power_net") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let lib_id = match crate::tools::opt_string(args, "lib_id") {
        Ok(lib_id) => lib_id,
        Err(e) => return Ok(e),
    };
    let requested = match require_array(args, "pins") {
        Ok(v) => v.clone(),
        Err(e) => return Ok(e),
    };
    if requested.is_empty() {
        return Ok(crate::tools::invalid_arg("pins", "give at least one pin"));
    }
    let max_gap = match &args["max_gap"] {
        serde_json::Value::Null => 10.16,
        v => match v.as_f64() {
            Some(gap) if gap >= 0.0 => gap,
            _ => {
                return Ok(crate::tools::invalid_arg(
                    "max_gap",
                    "must be a number of mm, 0 or more",
                ));
            }
        },
    };
    let stub_length = match power_stub_length(args, false) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let (_content, tree, mut sch) = match crate::tools::load_schematic_or_refusal(&sch_path)? {
        Ok(loaded) => loaded,
        Err(refusal) => return Ok(refusal),
    };
    // Ownership first, like the other placers: an unowned sheet is a
    // conflict whatever pins were named.
    let context = match crate::tools::sheet_instance_context(&sch_path, &mut sch) {
        Ok(context) => context,
        Err(error) => return Ok(error.into_tool_result()),
    };
    if let Err(error) = crate::tools::validate_sheet_instance_state(&sch_path, &sch, &context) {
        return Ok(error.into_tool_result());
    }

    // Validate every selector before planning. Missing pin geometry is a
    // safety refusal, distinct from a stale or ambiguous selector.
    let mut points: Vec<PowerPoint> = Vec::new();
    let (mut obstacles, placed_pins) = PowerObstacles::with_drawn_pins(&tree);
    let mut errors = Vec::new();
    let mut blocking_reasons = Vec::new();
    for (index, pin) in requested.iter().enumerate() {
        let field = |key: &str| {
            pin[key].as_str().map(str::to_owned).ok_or_else(|| {
                crate::tools::invalid_arg(
                    &format!("pins[{index}].{key}"),
                    "missing or not a string",
                )
            })
        };
        let (reference, pin_number) = match (field("reference"), field("pin_number")) {
            (Ok(r), Ok(n)) => (r, n),
            (Err(e), _) | (_, Err(e)) => return Ok(e),
        };
        let rotation_index = match &pin["rotation"] {
            serde_json::Value::Null => None,
            value if value.as_f64().is_some() => Some(index),
            _ => {
                return Ok(crate::tools::invalid_arg(
                    &format!("pins[{index}].rotation"),
                    "must be a finite number of degrees",
                ));
            }
        };
        if obstacles.pin_geometry_unresolved(&reference) {
            let reason = obstacles
                .unresolved_pin_reason()
                .expect("reference is unresolved");
            errors.push(json!({
                "reference": reference,
                "pin_number": pin_number,
                "kind": "plan_blocked",
                "reasons": [&reason],
            }));
            blocking_reasons.push(reason);
            continue;
        }
        let (endpoint, outward) = match resolve_power_pin(&placed_pins, &reference, &pin_number) {
            Ok(pin) => (schematic_pin_endpoint(&pin.pin, pin.t), pin.outward()),
            Err(e) => return Ok(e),
        };
        let pin = (reference, pin_number);
        match points.iter_mut().find(|p| p.endpoint == endpoint) {
            Some(point) => {
                point.rotation_requests.extend(rotation_index);
                if !point.pins.contains(&pin) {
                    point.pins.push(pin);
                }
            }
            None => points.push(PowerPoint {
                pins: vec![pin],
                endpoint,
                outward,
                rotation_requests: rotation_index.into_iter().collect(),
                rotation: None,
            }),
        }
    }

    let mut existing = ExistingPower::new(&tree, &power_net);
    let mut already_connected = Vec::new();
    points.retain(|point| match existing.at(point.endpoint) {
        Some(existing) => {
            already_connected.push(json!({
                "pins": point.pins_json(),
                "existing_reference": existing,
                "x": round6(point.endpoint.0),
                "y": round6(point.endpoint.1),
            }));
            false
        }
        None => true,
    });

    let mut plans = Vec::new();
    let mut unjoined = Vec::new();
    for (index, group) in group_power_points(points, max_gap).into_iter().enumerate() {
        let mut not_joined_reason = None;
        if group.len() > 1 {
            let (wires, pin_at) = power_bar(&group, stub_length);
            let own: Vec<_> = group.iter().map(|point| point.endpoint).collect();
            let depth = group[0].depth_and_cross().0;
            let blocker = if group.iter().any(|point| point.depth_and_cross().0 != depth) {
                Some("pin tips are not exactly aligned for a shared bar".into())
            } else {
                match obstacles.blocking(&wires, &own) {
                    some @ Some(_) => some,
                    None => power_wires_refusal(&tree, &sch, &wires, &own, &power_net)?,
                }
            };
            if let Some(reason) = blocker {
                not_joined_reason = Some(reason);
            } else {
                obstacles.wires.extend(wires.iter().copied());
                obstacles.points.push((pin_at, "pin"));
                plans.push((
                    index,
                    PlannedPower {
                        outward: group[0].outward,
                        points: group,
                        pin_at,
                        wires,
                        not_joined_reason: None,
                    },
                ));
                continue;
            }
        }
        unjoined.push((index, group, not_joined_reason));
    }
    for (index, group, not_joined_reason) in unjoined {
        for mut point in group {
            let checked =
                match checked_power_stub(&obstacles, point.endpoint, point.outward, stub_length) {
                    Ok(stub) => match power_wires_refusal(
                        &tree,
                        &sch,
                        &[stub],
                        &[point.endpoint],
                        &power_net,
                    )? {
                        Some(reason) => Err(vec![reason]),
                        None => Ok(stub),
                    },
                    Err(reasons) => Err(reasons),
                };
            let stub = match checked {
                Ok(stub) => stub,
                Err(reasons) => {
                    if obstacles.unresolved_pins.is_empty()
                        && point.rotation_requests.len() > 1
                        && let Err(error) = power_rotation_agreement(&point, &requested, false)
                    {
                        return Ok(error);
                    }
                    errors.extend(point.pins.iter().map(|(reference, pin_number)| {
                        json!({
                            "reference": reference,
                            "pin_number": pin_number,
                            "kind": "plan_blocked",
                            "reasons": reasons,
                        })
                    }));
                    for reason in reasons {
                        if !blocking_reasons.contains(&reason) {
                            blocking_reasons.push(reason);
                        }
                    }
                    continue;
                }
            };
            point.rotation = match power_rotation_agreement(&point, &requested, true) {
                Ok(rotation) => rotation,
                Err(error) => return Ok(error),
            };
            obstacles.wires.push(stub);
            obstacles.points.push((stub.1, "pin"));
            plans.push((
                index,
                PlannedPower {
                    pin_at: stub.1,
                    outward: point.outward,
                    points: vec![point],
                    wires: vec![stub],
                    not_joined_reason: not_joined_reason.clone(),
                },
            ));
        }
    }
    plans.sort_by_key(|(index, _)| *index);
    let plans: Vec<_> = plans.into_iter().map(|(_, plan)| plan).collect();

    if plans.is_empty() {
        let mut reply = json!({
            "power_net": power_net,
            "groups": [],
            "already_connected": already_connected,
            "placed_count": 0,
            "wires_added_count": 0,
            "junctions_added": [],
        });
        if !errors.is_empty() {
            reply["message"] = json!(format!(
                "No new power stubs could be drawn. Nothing was written. {PLACE_ON_WIRE}"
            ));
            reply["error"] = json!({
                "kind": "plan_blocked",
                "operation": "batch_add_power_symbol",
                "reasons": blocking_reasons,
            });
            reply["errors"] = json!(errors);
            let mut result = CallToolResult::json(&reply);
            result.is_error = true;
            return Ok(result);
        }
        return Ok(CallToolResult::json(&reply));
    }

    let (lib_id, lib_id_source) = power_lib_id(lib_id, &tree, &power_net);
    if let Err(refusal) = embed_power_symbol(
        &sch_path,
        &mut sch,
        &lib_id,
        lib_id_source,
        "batch_add_power_symbol",
    ) {
        return Ok(refusal);
    }
    let Some(power_pin) = power_symbol_pin(&sch, &lib_id) else {
        return Ok(crate::tools::invalid_arg(
            power_symbol_field(lib_id_source),
            format!("'{lib_id}' does not have exactly one pin"),
        ));
    };

    let existing_wires = cse_wires_to_sexp(&sch);
    let (ratios, text_ratios) = saved_label_ratios(&sch_path);
    let mut numbering = PwrNumbering::for_sheet(&sch_path, &sch, &lib_id, &context);
    let mut placed = Vec::new();
    let mut new_wires: Vec<copperpour_sexp::schematic::Wire> = Vec::new();
    let planned_wire_ids: Vec<Vec<String>> = plans
        .iter()
        .map(|plan| {
            plan.wires
                .iter()
                .map(|&((x1, y1), (x2, y2))| {
                    let uuid = sch.add_wire(x1, y1, x2, y2).uuid.clone();
                    new_wires.push(Wire {
                        x1,
                        y1,
                        x2,
                        y2,
                        uuid: Some(uuid.clone()),
                    });
                    uuid
                })
                .collect()
        })
        .collect();
    // Joined symbols have fixed rotation. Draw them before choosing a lone
    // symbol's rotation so the trial sees their bodies and fields as well as
    // their wires, even when the joined group was requested later.
    let mut placement_order: Vec<_> = plans.iter().zip(planned_wire_ids).enumerate().collect();
    placement_order.sort_by_key(|(_, (plan, _))| plan.points.len() == 1);
    for (index, (plan, wire_uuids)) in placement_order {
        if let [point] = plan.points.as_slice() {
            let (_, placement, pin) = add_power_on_pin(
                &mut sch,
                &context,
                &mut numbering,
                &power_net,
                &lib_id,
                &power_pin,
                point.endpoint,
                point.outward,
                Some((plan.wires[0], wire_uuids[0].clone())),
                point.rotation,
                &tree,
                ratios,
            )?;
            placed.push((index, (placement, wire_uuids, Some(pin))));
            continue;
        }
        let rotation = copperpour_sexp::schematic::rotation_facing(&power_pin, plan.outward);
        let (x, y) = power_symbol_origin(&power_pin, plan.pin_at, rotation);
        let (_, _, placement) = add_power_symbol_to(
            &mut sch,
            &context,
            &mut numbering,
            &lib_id,
            &power_net,
            x,
            y,
            rotation,
        );
        placed.push((index, (placement, wire_uuids, None)));
    }
    placed.sort_by_key(|(index, _)| *index);

    // Dots where a stub meets the bar mid-span, and where a new power pin
    // lands mid-wire; KiCad connects neither without one.
    let all_wires: Vec<Wire> = existing_wires.iter().chain(&new_wires).cloned().collect();
    let on_new = |(x, y): (f64, f64)| {
        new_wires
            .iter()
            .any(|w| point_on_segment(x, y, w.x1, w.y1, w.x2, w.y2, 0.01))
    };
    let mut junctions: Vec<(f64, f64)> = find_t_junctions(&all_wires, 0.01)
        .into_iter()
        .filter(|p| on_new(*p))
        .collect();
    let power_pins: Vec<(f64, f64)> = plans.iter().map(|p| p.pin_at).collect();
    for w in &all_wires {
        junctions.extend(pins_mid_segment(&power_pins, w.x1, w.y1, w.x2, w.y2));
    }
    // A bar's corners and its power pin, judged as a new wire's ends are: a
    // two-pin group's symbol sits on a corner, where the stub, the bar and
    // the power pin are three exits (#376).
    let exits: Vec<(f64, f64)> = power_junction_exits(&tree)
        .into_iter()
        .chain(power_pins.iter().copied())
        .collect();
    for plan in &plans {
        // `power_bar` draws the bar last.
        let Some(&(first, last)) = plan.wires.last() else {
            continue;
        };
        junctions.extend(
            [first, last, plan.pin_at]
                .into_iter()
                .filter(|&(x, y)| wire_end_needs_junction(&all_wires, &exits, x, y, 0.01)),
        );
    }
    let mut junctions_added: Vec<(f64, f64)> = Vec::new();
    for (x, y) in junctions {
        let present = sch
            .junctions
            .iter()
            .map(|j| (j.x, j.y))
            .chain(junctions_added.iter().copied())
            .any(|(jx, jy)| points_coincident(x, y, jx, jy, 0.01));
        if !present {
            sch.add_junction(x, y);
            junctions_added.push((x, y));
        }
    }
    sch.overwrite()?;

    let uncertain = |reason: String| {
        Ok(crate::tools::mutation_outcome_uncertain(
            &sch_path,
            "batch_add_power_symbol",
            reason,
        ))
    };
    #[cfg(test)]
    power_orientation_tests::run_before_power_readback(&sch_path);
    let committed_source = match read_consistent(&sch_path) {
        Ok(source) => source,
        Err(error) => return uncertain(format!("saved schematic could not be read: {error}")),
    };
    let committed = match cse::Schematic::from_source(&sch_path, committed_source.as_str()) {
        Ok(committed) => committed,
        Err(error) => return uncertain(format!("saved schematic could not be loaded: {error}")),
    };
    let committed_tree = match parse_sexp(&committed_source) {
        Ok(tree) => tree,
        Err(error) => return uncertain(format!("saved wire placement could not be read: {error}")),
    };
    let committed_wires = extract_wires(&committed_tree);
    let committed_junctions = copperpour_sexp::schematic::extract_junctions(&committed_tree);
    for w in &new_wires {
        let found = w.uuid.as_deref().and_then(|uuid| {
            observed_power_wire(&committed_wires, uuid, (w.x1, w.y1), (w.x2, w.y2))
        });
        if found.is_none() {
            return uncertain(format!(
                "wire {} is not in the saved file",
                w.uuid.as_deref().unwrap_or("")
            ));
        }
    }
    for &(x, y) in &junctions_added {
        if !committed_junctions
            .iter()
            .any(|&(jx, jy)| points_coincident(x, y, jx, jy, 0.01))
        {
            return uncertain(format!(
                "junction at ({}, {}) is not in the saved file",
                fmt_f64(x),
                fmt_f64(y)
            ));
        }
    }

    let mut groups = Vec::new();
    for (plan, (_, (placement, wire_uuids, pin))) in plans.iter().zip(&placed) {
        let observed = match crate::tools::sch_components::placed_component_readback(
            &sch_path, &committed, placement, &context,
        ) {
            Ok(observed) => observed,
            Err(error) => {
                return uncertain(format!(
                    "saved power symbol readback failed: {}",
                    crate::tools::sch_batch::error_text(&error)
                ));
            }
        };
        let pins: Vec<serde_json::Value> = plan
            .points
            .iter()
            .flat_map(|p| p.pins_json().as_array().cloned().unwrap_or_default())
            .collect();
        let mut group = json!({
            "pins": pins,
            "joined": plan.points.len() > 1,
            "symbol": {
                "reference": observed["reference"],
                "lib_id": observed["lib_id"],
                "uuid": observed["uuid"],
                "x": observed["x"],
                "y": observed["y"],
                "rotation": observed["rotation"],
            },
            "wire_uuids": wire_uuids,
        });
        if let Some(pin) = pin {
            let symbol = &mut group["symbol"];
            if let Err(reason) = pin.disclose(symbol, &tree, &committed_tree, ratios) {
                return uncertain(reason);
            }
        } else {
            let ignored: Vec<_> = pins
                .iter()
                .filter(|pin| {
                    requested.iter().any(|entry| {
                        !entry["rotation"].is_null()
                            && entry["reference"] == pin["reference"]
                            && entry["pin_number"] == pin["pin_number"]
                    })
                })
                .collect();
            if !ignored.is_empty() {
                group["ignored_rotations"] = json!(ignored);
            }
        }
        if let Some(reason) = &plan.not_joined_reason {
            group["not_joined_reason"] = json!(reason);
        }
        groups.push(group);
    }

    let mut reply = json!({
        "power_net": power_net,
        "lib_id_source": lib_id_source,
        "groups": groups,
        "already_connected": already_connected,
        "placed_count": placed.len(),
        "wires_added_count": new_wires.len(),
        "junctions_added": junctions_added
            .iter()
            .map(|(x, y)| json!({"x": round6(*x), "y": round6(*y)}))
            .collect::<Vec<_>>(),
    });
    if !errors.is_empty() {
        reply["errors"] = json!(errors);
        reply["message"] = json!(format!(
            "Some power stubs could not be drawn; see errors. {PLACE_ON_WIRE}"
        ));
    }
    numbering.disclose(&mut reply);
    let merged_nets = crate::tools::sch_connectivity::newly_merged_nets(&tree, &committed_tree);
    if !merged_nets.is_empty() {
        reply["merged_nets"] = json!(merged_nets);
    }
    disclose_assumed_ratios(&mut reply, &text_ratios);
    Ok(CallToolResult::json(&reply))
}

#[cfg(test)]
mod batch_power_tests;
#[cfg(test)]
mod power_on_pin_tests;
#[cfg(test)]
mod power_orientation_tests;
#[cfg(test)]
mod power_symbol_tests;
