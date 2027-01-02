use super::sch_analysis::{PIN_SYMBOL_DIAMETER_MM, pin_symbol_shortens_stem};
use super::{
    ToolDef, get_path, invalid_arg,
    sch_hierarchy::paper_dimensions,
    sch_project_text::{ProjectSettings, label_ratios, owning_project, unit_notation},
    sch_shapes::{saved_arc_center, saved_shape_bounds},
};
use crate::{mcp::protocol::CallToolResult, tool};
use copperpour_sexp::{
    PinTransform, SexpError, SexpNode,
    bounds::Bbox,
    command::item_uuid,
    drawing_sheet::DrawingArea,
    geometry::{point_segment_distance, round6},
    parse_sexp,
    schematic::{
        LabelKind, LibPin, SymbolBounds, SymbolInstance, find_lib_symbol, parse_lib_pin,
        read_schematic, rule_area_outline, symbol_instance, symbol_parts_for_body_style,
    },
    text_bounds::{
        LabelPlacement, LabelRatios, PinNameChoice, TextExtent, TextPlot, UnitNotation,
        check_text_extent, directive_flag_with_pen, flag, free_note_bounds_with_pen,
        label_placement_with_plot, library_text_bounds_with_pen, pin_text_bounds,
        saved_field_bounds_with_plot, sheet_file_field_bounds, symbol_field_extent_with_plot,
        unwrapped_text_box_bounds_with_plot,
    },
    transform_pin,
    writer::read_consistent,
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, ops::RangeInclusive, path::Path};

mod image;

pub(super) fn tool_def() -> ToolDef {
    tool!(
        "check_schematic_page_fit",
        "Check one saved schematic against its inner frame and title block without changing it. \
         Includes labels at the project's text offset and label size ratios, labels, fields, \
         notes, unwrapped text boxes, directive labels and single-line quarter-turn \
         library-symbol graphic text at the project's line thickness and overbar offset \
         ratio, pin text and stacked pin numbers at the project's line thickness, multi-unit \
         reference suffixes from project settings and symbol unit names, pin graphic styles, \
         visible no-connect pins and selected pin alternates at the default pin symbol size \
         and line width, the X over a do-not-populate symbol whose visible pins are plain \
         lines and whose body has no text, rule areas, and PNG images by their whole \
         rectangle. A symbol on a reused sheet is checked with its Reference and unit in \
         every placement. Reports per-item overflow and intrusion in millimetres. fits is \
         null when there is no known conflict but the drawing area or some item bounds could \
         not be checked.",
        json!({
            "type": "object",
            "properties": {
                "schematic": { "type": "string", "description": "Path to the saved .kicad_sch file" }
            },
            "required": ["schematic"]
        }),
        |args, _ctx| async move { handle_check_schematic_page_fit(args) }
    )
}

fn handle_check_schematic_page_fit(args: &Value) -> anyhow::Result<CallToolResult> {
    let requested = get_path(args, "schematic")?;
    let path = match requested.canonicalize() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::file_not_found(&requested),
                format!("Schematic not found: {}", requested.display()),
            ));
        }
        result => result?,
    };
    let (_, tree) = match read_schematic(&path) {
        Err(error @ SexpError::Parse { .. }) => {
            return Ok(invalid_arg("schematic", error.to_string()));
        }
        result => result?,
    };
    if tree.head() != Some("kicad_sch") {
        return Ok(invalid_arg("schematic", "must be a KiCad schematic"));
    }
    let mut plot = PlotSettings::default();
    let (source, area) = drawing_area(&path, &tree, &mut plot);
    let mut findings = Vec::new();
    let mut unmeasured = Vec::new();
    let mut measured_count = 0;
    if let Ok(area) = area {
        let title = from_bbox(area.title_block);
        let lib = tree
            .find("lib_symbols")
            .map(|s| s.find_all("symbol"))
            .unwrap_or_default();
        for node in tree.children().unwrap_or_default() {
            let Some(kind) = layout_item_kind(node) else {
                continue;
            };
            let id = json!({ "kind": kind, "uuid": item_uuid(node) });
            let measured = measure_layout_item(node, kind, &lib, area.frame, title, &plot);
            if let Some(reason) = measured.missing.first() {
                let mut missed = id.clone();
                missed["reason"] = json!(reason);
                if measured.missing.len() > 1 {
                    missed["reasons"] = json!(measured.missing);
                }
                unmeasured.push(missed);
            }
            if let Some(bounds) = measured.bounds {
                measured_count += usize::from(measured.missing.is_empty());
                if let Some(finding) = violation(id, bounds, measured.intrudes, area.frame) {
                    findings.push(finding);
                }
            }
        }
    }
    let complete = area.is_ok() && unmeasured.is_empty();
    let fits = if findings.is_empty() {
        complete.then_some(true)
    } else {
        Some(false)
    };
    Ok(CallToolResult::json(&json!({
        "schematic": path,
        "drawing_sheet": source,
        "drawing_area": area.ok().map(|a| json!({
            "frame": bbox_json(from_bbox(a.frame)), "title_block": bbox_json(from_bbox(a.title_block))
        })),
        "drawing_area_unavailable": area.err(),
        "fits": fits,
        "coverage_complete": complete,
        "measured_count": measured_count,
        "unmeasured": unmeasured,
        "findings": findings
    })))
}

/// The saved sheet's inner frame and title block, as `check_schematic_page_fit`
/// reads them.
pub fn schematic_drawing_area(path: &Path, tree: &SexpNode) -> Result<DrawingArea, &'static str> {
    drawing_area(path, tree, &mut PlotSettings::default()).1
}

fn paper_size(tree: &SexpNode) -> Result<(f64, f64), &'static str> {
    let Some(paper) = tree.find("paper") else {
        return paper_dimensions("A4").map_err(|_| "invalid_paper_size");
    };
    let kind = paper
        .get(1)
        .and_then(SexpNode::as_str)
        .ok_or("invalid_paper_size")?;
    if kind == "User" {
        return Err("unsupported_paper_size");
    }
    let (w, h) = paper_dimensions(kind).map_err(|_| "invalid_paper_size")?;
    match paper.get(2) {
        None => Ok((w, h)),
        Some(value) if value.as_str() == Some("portrait") && paper.get(3).is_none() => Ok((h, w)),
        _ => Err("invalid_paper_size"),
    }
}

fn drawing_area(
    path: &Path,
    tree: &SexpNode,
    plot: &mut PlotSettings,
) -> (Value, Result<DrawingArea, &'static str>) {
    let paper = paper_size(tree);
    plot.legacy_image_size = tree
        .find_f64("version")
        .is_some_and(|version| version <= 20230121.0);
    let (owner, settings) = match owning_project(path) {
        Ok(Some(owned)) => owned,
        Ok(None) => {
            let root = tree.find_str("uuid").map(|uuid| format!("/{uuid}"));
            plot.sheet_paths = root.into_iter().collect();
            return (
                json!({ "kind": "builtin" }),
                paper.and_then(DrawingArea::builtin),
            );
        }
        Err((source, reason)) => return unresolved(source, reason),
    };
    let project = owner.project_file;
    let source = json!({ "project": project });
    *plot = PlotSettings {
        legacy_image_size: plot.legacy_image_size,
        sheet_paths: owner.instance_paths,
        ..PlotSettings::from_project(&settings)
    };
    let setting = match settings.get("schematic") {
        None => None,
        Some(Value::Object(schematic)) => schematic.get("page_layout_descr_file"),
        _ => return unresolved(source, "invalid_worksheet_setting"),
    };
    let configured = match setting {
        None => "",
        Some(Value::String(name)) => name,
        _ => return unresolved(source, "invalid_worksheet_setting"),
    };
    if configured.is_empty() {
        return (
            json!({ "kind": "builtin", "project": project }),
            paper.and_then(DrawingArea::builtin),
        );
    }
    let mut source = json!({ "project": project, "configured_path": configured });
    let name = configured
        .strip_prefix("${KIPRJMOD}/")
        .or_else(|| configured.strip_prefix("${KIPRJMOD}\\"))
        .unwrap_or(configured);
    let worksheet = copperpour_sexp::writer::parent_directory(&project).join(name);
    if name.is_empty() || name.contains('$') || !worksheet.is_file() {
        return unresolved(source, "unresolved_worksheet_path");
    }
    let Ok(text) = read_consistent(&worksheet) else {
        return unresolved(source, "unreadable_worksheet");
    };
    let Ok(tree) = parse_sexp(&text) else {
        return unresolved(source, "invalid_worksheet");
    };
    source["kind"] = json!("custom");
    let geometry = paper.and_then(|paper| DrawingArea::custom(paper, &tree));
    (source, geometry)
}

fn unresolved(
    mut source: Value,
    reason: &'static str,
) -> (Value, Result<DrawingArea, &'static str>) {
    source["kind"] = json!("unresolved");
    source["reason"] = json!(reason);
    (source, Err(reason))
}

const REFERENCE_NOT_MEASURED: &str = "per_instance_reference_not_measured";
const UNIT_NOT_MEASURED: &str = "per_instance_unit_not_measured";

type Point = (f64, f64);
/// The two strokes of an X.
type Cross = [(Point, Point); 2];
/// KiCad's 6 mil default line. Pin strokes and library graphics of width 0 plot at this
/// whatever the project's `default_line_thickness`, which text and sheet shapes follow.
const DEFAULT_PLOT_PEN_MM: f64 = 0.1524;
/// KiCad's fixed `TARGET_PIN_RADIUS` (15 mil), the reach of a no-connect pin's
/// X and the radius of the circle around a dangling tip.
const TARGET_PIN_RADIUS_MM: f64 = 0.381;
/// Half the 18 mil line of `SCH_SYMBOL::PlotDNP`, whatever the project's line width.
const DNP_PEN_RADIUS_MM: f64 = 0.2286;

struct PlotSettings {
    pen: f64,
    measure_pin_decorations: bool,
    label_ratios: LabelRatios,
    junction_diameter: f64,
    min_junction_diameter: f64,
    wire_width: f64,
    variable_wire_width: bool,
    intersheet_refs: bool,
    overbar_ratio: f64,
    unit_notation: UnitNotation,
    /// Whether the file is old enough for KiCad to draw images at 300 PPI.
    legacy_image_size: bool,
    /// Every hierarchy path the sheet is placed at, or none when not known.
    sheet_paths: Vec<String>,
}

impl Default for PlotSettings {
    fn default() -> Self {
        Self {
            pen: DEFAULT_PLOT_PEN_MM,
            measure_pin_decorations: true,
            label_ratios: LabelRatios::default(),
            junction_diameter: 0.9144,
            min_junction_diameter: 0.25908,
            wire_width: DEFAULT_PLOT_PEN_MM,
            variable_wire_width: false,
            intersheet_refs: false,
            overbar_ratio: 1.23,
            unit_notation: UnitNotation::default(),
            legacy_image_size: false,
            sheet_paths: Vec::new(),
        }
    }
}

impl PlotSettings {
    fn from_project(project: &ProjectSettings) -> Self {
        let drawing = project.get("schematic").and_then(|s| s.get("drawing"));
        let number = |key, default| {
            drawing
                .and_then(|d| d.get(key))
                .and_then(Value::as_f64)
                .unwrap_or(default)
        };
        let classes = project
            .get("net_settings")
            .and_then(|n| n.get("classes"))
            .and_then(Value::as_array);
        let wire_width = |class: &Value| class["wire_width"].as_f64().unwrap_or(6.0);
        let default_width_mils = classes
            .and_then(|classes| classes.iter().find(|c| c["name"] == "Default"))
            .map_or(6.0, wire_width);
        let variable_wire_width = classes.is_some_and(|classes| {
            classes
                .iter()
                .any(|class| wire_width(class) != default_width_mils)
        });
        let choice = drawing
            .and_then(|d| d["junction_size_choice"].as_u64())
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(3);
        let multiplier = [0.0, 1.7, 4.0, 6.0, 9.0, 12.0]
            .get(choice)
            .copied()
            .unwrap_or(6.0);
        // KiCad rounds a size to its 1/254 mil unit, then resets one outside its
        // range to the default.
        let mils = |key, range: RangeInclusive<f64>, default| {
            let loaded = (number(key, default) * 254.0).round() / 254.0;
            if range.contains(&loaded) {
                loaded
            } else {
                default
            }
        };
        let line_mils = mils("default_line_thickness", 5.0..=1000.0, 6.0);
        let pin_symbol_mils = mils("pin_symbol_size", 0.0..=1000.0, 25.0);
        Self {
            pen: line_mils * 0.0254,
            measure_pin_decorations: pin_symbol_mils == 25.0 && line_mils == 6.0,
            label_ratios: label_ratios(project),
            junction_diameter: (default_width_mils * multiplier * 0.0254).max(0.0001),
            min_junction_diameter: default_width_mils * 1.7 * 0.0254,
            wire_width: default_width_mils * 0.0254,
            variable_wire_width,
            intersheet_refs: drawing
                .and_then(|d| d["intersheets_ref_show"].as_bool())
                .unwrap_or(false),
            overbar_ratio: number("overbar_offset_ratio", 1.23),
            unit_notation: unit_notation(project),
            legacy_image_size: false,
            sheet_paths: Vec::new(),
        }
    }

    fn text_plot(&self) -> TextPlot {
        TextPlot {
            default_pen: self.pen,
            overbar_ratio: self.overbar_ratio,
        }
    }
}

#[derive(Default)]
struct Measurement {
    frame: Bbox,
    bounds: Option<SymbolBounds>,
    intrudes: bool,
    missing: Vec<&'static str>,
}

impl Measurement {
    fn record(&mut self, result: Result<(), &'static str>) {
        if let Err(reason) = result
            && !self.missing.contains(&reason)
        {
            self.missing.push(reason);
        }
    }

    fn include(&mut self, bounds: SymbolBounds, intrudes: bool) {
        merge(&mut self.bounds, bounds);
        self.intrudes |= intrudes;
    }

    fn include_box(
        &mut self,
        bounds: SymbolBounds,
        title: SymbolBounds,
    ) -> Result<(), &'static str> {
        if ![bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y]
            .into_iter()
            .all(f64::is_finite)
        {
            return Err("invalid_item_geometry");
        }
        self.include(bounds, bounds.interiors_intersect(title));
        Ok(())
    }

    fn include_segment(&mut self, (a, b): (Point, Point), title: SymbolBounds) {
        self.include(SymbolBounds::spanning(a, b), title.segment_enters(a, b));
    }

    fn include_stroked_segment(
        &mut self,
        (a, b): (Point, Point),
        radius: f64,
        title: SymbolBounds,
    ) {
        self.include(
            grow(SymbolBounds::spanning(a, b), radius),
            stroked_segment_intersects(title, a, b, radius),
        );
    }

    fn include_circle(&mut self, (x, y): Point, inner: f64, outer: f64, title: SymbolBounds) {
        let near =
            (x - x.clamp(title.min_x, title.max_x)).hypot(y - y.clamp(title.min_y, title.max_y));
        let far = (x - title.min_x)
            .abs()
            .max((x - title.max_x).abs())
            .hypot((y - title.min_y).abs().max((y - title.max_y).abs()));
        self.include(
            grow(SymbolBounds::spanning((x, y), (x, y)), outer),
            near < outer && far > inner,
        );
    }

    fn include_pin(
        &mut self,
        pin: &LibPin,
        shape: Option<&str>,
        transform: PinTransform,
        plot: &PlotSettings,
        title: SymbolBounds,
    ) -> Result<(), &'static str> {
        let a = pin.rotation.to_radians();
        // `along` the pin from its tip and `across` it, in millimetres.
        let at = |along: f64, across: f64| {
            transform_pin(
                pin.local_x + along * a.cos() - across * a.sin(),
                pin.local_y + along * a.sin() + across * a.cos(),
                transform,
            )
        };
        let (tip, root) = (at(0.0, 0.0), at(pin.length, 0.0));
        if ![tip.0, tip.1, root.0, root.1]
            .into_iter()
            .all(f64::is_finite)
        {
            return Err("invalid_pin_geometry");
        }
        let half_pen = DEFAULT_PLOT_PEN_MM / 2.0;
        let no_connect = pin.electrical_type == "no_connect";
        if shape == Some("line") && !no_connect {
            self.include_stroked_segment((tip, root), half_pen, title);
            return Ok(());
        }

        // The strokes of SCH_PIN::PlotPinType.
        let size = PIN_SYMBOL_DIAMETER_MM;
        let radius = size / 2.0;
        let (outer, apex) = (at(pin.length - size, 0.0), at(pin.length + size, 0.0));
        let wedge = |to: Point| [-radius, radius].map(|across| (at(pin.length, across), to));
        // KiCad draws the active-low slopes above a horizontal pin and left of
        // a vertical one, however the symbol is rotated or mirrored.
        let (dx, dy) = (outer.0 - root.0, outer.1 - root.1);
        let raised = |(x, y): Point| (x - dy.abs(), y - dx.abs());
        let slope = [(outer, raised(outer)), (raised(outer), root)];
        let cross = |(x, y): Point, r: f64| {
            [
                ((x - r, y - r), (x + r, y + r)),
                ((x + r, y - r), (x - r, y + r)),
            ]
        };

        let mut strokes = Vec::new();
        let mut ring = false;
        match shape.filter(|_| plot.measure_pin_decorations) {
            Some("line") => {}
            Some("inverted") => ring = true,
            Some("clock") => strokes.extend(wedge(apex)),
            Some("inverted_clock") => {
                ring = true;
                strokes.extend(wedge(apex));
            }
            Some("input_low") => strokes.extend(slope),
            Some("clock_low") => {
                strokes.extend(wedge(apex));
                strokes.extend(slope);
            }
            Some("output_low") => strokes.push((raised(root), outer)),
            Some("edge_clock_high") => strokes.extend(wedge(outer)),
            Some("non_logic") => strokes.extend(cross(root, radius)),
            _ => {
                self.include_stroked_segment((tip, root), half_pen, title);
                return Err("pin_decoration_not_measured");
            }
        }
        if ring {
            self.include_circle(
                at(pin.length - radius, 0.0),
                radius - half_pen,
                radius + half_pen,
                title,
            );
        }
        if no_connect {
            strokes.extend(cross(tip, TARGET_PIN_RADIUS_MM));
        }
        let shortened = shape.is_some_and(pin_symbol_shortens_stem);
        strokes.push((tip, if shortened { outer } else { root }));
        for stroke in strokes {
            self.include_stroked_segment(stroke, half_pen, title);
        }
        Ok(())
    }

    fn include_rect_edges(&mut self, bounds: SymbolBounds, pen: f64, title: SymbolBounds) {
        let edges = corners(bounds);
        for i in 0..edges.len() {
            self.include_stroked_segment((edges[i], edges[(i + 1) % edges.len()]), pen, title);
        }
    }

    fn include_uncertain_outline(&mut self, bounds: SymbolBounds, title: SymbolBounds) {
        if bounds.interiors_intersect(title) || frame_overflow(bounds, self.frame) != [0.0; 4] {
            self.record(Err("patterned_geometry_not_measured"));
        } else {
            self.include(bounds, false);
        }
    }
}

pub(super) fn stroked_segment_intersects(
    bounds: SymbolBounds,
    a: Point,
    b: Point,
    radius: f64,
) -> bool {
    let closest = |(x, y): Point| {
        (
            x.clamp(bounds.min_x, bounds.max_x),
            y.clamp(bounds.min_y, bounds.max_y),
        )
    };
    let distance = |(x, y): Point, (u, v): Point| (x - u).hypot(y - v);
    bounds.segment_enters(a, b)
        || [a, b].into_iter().any(|p| distance(p, closest(p)) < radius)
        || corners(bounds)
            .into_iter()
            .any(|p| point_segment_distance(p, a, b) < radius)
}

fn corners(b: SymbolBounds) -> [Point; 4] {
    [
        (b.min_x, b.min_y),
        (b.max_x, b.min_y),
        (b.max_x, b.max_y),
        (b.min_x, b.max_y),
    ]
}

fn merge(into: &mut Option<SymbolBounds>, bounds: SymbolBounds) {
    let all = into.get_or_insert(bounds);
    all.include(bounds.min_x, bounds.min_y);
    all.include(bounds.max_x, bounds.max_y);
}

/// The two strokes of the X that `SCH_SYMBOL::PlotDNP` draws over a symbol
/// marked do-not-populate, or `None` when its body box cannot be measured.
fn dnp_marker(parts: &[&SexpNode], transform: PinTransform) -> Option<Cross> {
    // `GetBodyBoundingBox` takes the drawings and the pin roots;
    // `GetBodyAndPinsBoundingBox` adds the pins without their text.
    let (mut body, mut pins) = (None, None);
    for child in parts
        .iter()
        .flat_map(|part| part.children().unwrap_or_default())
    {
        if matches!(child.get(1), Some(SexpNode::Atom(a)) if a == "private") {
            continue;
        }
        match child.head() {
            Some("rectangle" | "polyline" | "arc" | "circle") => {
                // Unlike the plotted outline, a zero width adds nothing here.
                let pen = width(child).ok()?.max(0.0) / 2.0;
                let mut drawn = saved_shape_bounds(child)?;
                let fill = child.find("fill").and_then(|fill| fill.find_str("type"));
                if child.head() == Some("arc") && fill.is_some_and(|fill| fill != "none") {
                    // KiCad counts the centre of a filled arc, even outside its ink.
                    let (x, y) = saved_arc_center(child)?;
                    drawn.include(x, y);
                }
                merge(&mut body, grow(drawn, pen).placed(transform));
            }
            // The boxes KiCad takes for these are not the extents measured here.
            Some("bezier" | "text" | "text_box") => return None,
            Some("pin") => {
                let pin = parse_lib_pin(child)?;
                if pin.hidden {
                    continue;
                }
                if child.get(2).and_then(SexpNode::as_str) != Some("line") {
                    return None;
                }
                let segment = pin.placed_segment(transform);
                merge(
                    &mut body,
                    SymbolBounds::spanning(segment.root, segment.root),
                );
                // A library pin counts as dangling, which adds the circle that
                // marks an unconnected tip, unless its type never connects.
                let reach = match pin.electrical_type.as_str() {
                    "no_connect" | "free" => 0.0,
                    _ => TARGET_PIN_RADIUS_MM,
                };
                let tip = SymbolBounds::spanning(segment.tip, segment.tip);
                merge(&mut pins, grow(tip, reach));
            }
            _ => {}
        }
    }
    let body = body?;
    merge(&mut pins, body);
    let pins = pins?;
    let x = (body.min_x - pins.min_x).max(pins.max_x - body.max_x);
    let y = (body.min_y - pins.min_y).max(pins.max_y - body.max_y);
    // KiCad raises the vertical margin from the horizontal one it just raised.
    let x = (x * 0.6).max(y * 0.3);
    let y = (y * 0.6).max(x * 0.3);
    let [a, b, c, d] = corners(SymbolBounds {
        min_x: body.min_x - x,
        min_y: body.min_y - y,
        max_x: body.max_x + x,
        max_y: body.max_y + y,
    });
    Some([(a, c), (b, d)])
}

/// The Reference and unit KiCad shows for the symbol at each place its sheet is
/// used, or the reasons when its records don't tell.
fn placements(
    node: &SexpNode,
    saved: &SymbolInstance,
    sheet_paths: &[String],
) -> Result<BTreeSet<(String, u32)>, Vec<&'static str>> {
    let records = node
        .find("instances")
        .into_iter()
        .flat_map(|records| records.find_all("project"))
        .flat_map(|project| project.find_all("path"))
        .collect::<Vec<_>>();
    // KiCad looks a record up by its path alone, so a project's name doesn't
    // matter, and a record for a path the sheet isn't placed at has no effect.
    let placed = sheet_paths
        .iter()
        .map(|sheet| {
            let mut shown = records
                .iter()
                .filter(|record| record.get(1).and_then(SexpNode::as_str) == Some(sheet))
                .map(|record| {
                    let reference = record.find_str("reference").filter(|r| !r.is_empty())?;
                    let unit = record.find_f64("unit").filter(|unit| {
                        (1.0..=f64::from(u32::MAX)).contains(unit) && unit.fract() == 0.0
                    })?;
                    Some((reference.to_string(), unit as u32))
                });
            let first = shown.next()??;
            shown
                .all(|other| other.as_ref() == Some(&first))
                .then_some(first)
        })
        .collect::<Option<BTreeSet<_>>>();
    if let Some(placed) = placed.filter(|placed| !placed.is_empty()) {
        return Ok(placed);
    }
    // Without a record, KiCad shows the text of the placement it drew before.
    let mut missing = Vec::new();
    if sheet_paths.len() > 1
        || records
            .iter()
            .any(|record| record.find_str("reference") != Some(saved.reference.as_str()))
    {
        missing.push(REFERENCE_NOT_MEASURED);
    }
    if records
        .iter()
        .any(|record| record.find_f64("unit") != Some(f64::from(saved.unit)))
    {
        missing.push(UNIT_NOT_MEASURED);
    }
    if missing.is_empty() {
        Ok(BTreeSet::from([(saved.reference.clone(), saved.unit)]))
    } else {
        Err(missing)
    }
}

/// `property` with another text.
fn with_text(property: &SexpNode, text: &str) -> SexpNode {
    let mut property = property.clone();
    if let SexpNode::List(items) = &mut property
        && let Some(value) = items.get_mut(2)
    {
        *value = SexpNode::Str(text.to_string());
    }
    property
}

fn measure_symbol(
    node: &SexpNode,
    library: &[&SexpNode],
    title: SymbolBounds,
    plot: &PlotSettings,
    measured: &mut Measurement,
) -> Result<(), &'static str> {
    let mut instance = symbol_instance(node).ok_or("invalid_symbol")?;
    node.find("at")
        .and_then(SexpNode::finite_pair)
        .ok_or("invalid_symbol")?;
    if !instance.rotation.is_finite() {
        return Err("invalid_symbol");
    }
    let lib = find_lib_symbol(library, &instance);
    let shown = placements(node, &instance, &plot.sheet_paths);
    let units = match &shown {
        Ok(shown) => shown.iter().map(|(_, unit)| *unit).collect(),
        Err(reasons) => {
            for reason in reasons {
                measured.record(Err(reason));
            }
            // Unit zero selects only the parts shared by all placements.
            let unit_known = !reasons.contains(&UNIT_NOT_MEASURED);
            BTreeSet::from([if unit_known { instance.unit } else { 0 }])
        }
    };
    for unit in units {
        instance.unit = unit;
        measure_unit(node, &instance, lib, title, plot, measured);
    }
    // Check the parts separately: the space between a field and its symbol
    // is not an intrusion, even if their reported envelope covers that space.
    let text_plot = plot.text_plot();
    for property in node.find_all("property") {
        let name = property.get(1).and_then(SexpNode::as_str);
        if name == Some("Reference") {
            for (reference, unit) in shown.iter().flatten() {
                instance.unit = *unit;
                let property = with_text(property, reference);
                let field = symbol_field_extent_with_plot(
                    &property,
                    &instance,
                    lib,
                    Some(plot.unit_notation),
                    text_plot,
                )
                .and_then(|extent| match extent {
                    Some(extent) => measure_text(&property, extent, title, measured),
                    None => Ok(()),
                });
                measured.record(field);
            }
            continue;
        }
        let field = symbol_field_extent_with_plot(property, &instance, lib, None, text_plot)
            .and_then(|extent| {
                let Some(extent) = extent else {
                    return Ok(());
                };
                if name == Some("Value")
                    && lib.is_some_and(|lib| lib.find_str("power") == Some("local"))
                {
                    measured.record(Err("local_power_icon_not_measured"));
                }
                measure_text(property, extent, title, measured)
            });
        measured.record(field);
    }
    Ok(())
}

/// The drawing and pins of the symbol's `instance.unit`, without its fields.
fn measure_unit(
    node: &SexpNode,
    instance: &SymbolInstance,
    lib: Option<&SexpNode>,
    title: SymbolBounds,
    plot: &PlotSettings,
    measured: &mut Measurement,
) {
    let dnp = node.find_str("dnp") == Some("yes");
    let mut dnp_strokes = None;
    if let Some(lib) = lib {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum PlacedAlternate<'a> {
            Selected(&'a str),
            Ambiguous,
            Invalid,
        }
        let mut alternates = std::collections::HashMap::<&str, PlacedAlternate<'_>>::new();
        for pin in node.find_all("pin") {
            let Some(alt_node) = pin.find("alternate") else {
                continue;
            };
            let Some(number) = pin.get(1).and_then(SexpNode::as_str) else {
                continue;
            };
            let entry = match alt_node.get(1).and_then(SexpNode::as_str) {
                Some(name) if !name.is_empty() => PlacedAlternate::Selected(name),
                _ => PlacedAlternate::Invalid,
            };
            alternates
                .entry(number)
                .and_modify(|existing| {
                    if *existing != entry {
                        *existing = PlacedAlternate::Ambiguous;
                    }
                })
                .or_insert(entry);
        }
        let style = node
            .find_f64("body_style")
            .or_else(|| node.find_f64("convert"))
            .unwrap_or(1.0);
        if (1.0..=f64::from(u32::MAX)).contains(&style) && style.fract() == 0.0 {
            let style = style as u32;
            let transform = instance.pin_transform();
            let parts = symbol_parts_for_body_style(lib, instance.unit, style);
            if dnp && instance.unit != 0 {
                dnp_strokes = dnp_marker(&parts, transform);
            }
            for part in parts {
                for child in part.children().unwrap_or_default() {
                    let result = match child.head() {
                        Some("rectangle" | "polyline" | "arc" | "circle" | "bezier") => {
                            saved_shape_bounds(child)
                                .ok_or("invalid_symbol_shape")
                                .and_then(|b| {
                                    let bounds = grow(
                                        b.placed(transform),
                                        shape_pen_radius(child, DEFAULT_PLOT_PEN_MM)?,
                                    );
                                    if patterned_stroke(child) || patterned_fill(child) {
                                        measured.include_uncertain_outline(bounds, title);
                                        return Ok(());
                                    }
                                    if bounds.interiors_intersect(title) {
                                        measured.record(Err(
                                            "shape_title_block_intersection_not_measured",
                                        ));
                                    }
                                    if child.head() == Some("bezier") {
                                        if frame_overflow(bounds, measured.frame) != [0.0; 4] {
                                            measured.record(Err(
                                                "bezier_frame_intersection_not_measured",
                                            ));
                                        }
                                    } else {
                                        measured.include(bounds, false);
                                    }
                                    Ok(())
                                })
                        }
                        Some("text") => (|| {
                            if let Some(bounds) =
                                library_text_bounds_with_pen(child, transform, plot.pen)?
                            {
                                measured.include_box(bounds, title)?;
                            }
                            Ok(())
                        })(),
                        Some("text_box") => Err("library_symbol_graphic_text_not_measured"),
                        Some("pin") => (|| {
                            let mut pin = parse_lib_pin(child).ok_or("invalid_pin_geometry")?;
                            if pin.hidden {
                                return Ok(());
                            }
                            let mut shape = child.get(2).and_then(SexpNode::as_str);
                            if let Some(&placed) = alternates.get(pin.number.as_str()) {
                                let wanted = match placed {
                                    PlacedAlternate::Selected(name) => name,
                                    PlacedAlternate::Ambiguous => {
                                        return Err("ambiguous_pin_alternate");
                                    }
                                    PlacedAlternate::Invalid => {
                                        return Err("pin_alternate_not_measured");
                                    }
                                };
                                let alt = child
                                    .find_all("alternate")
                                    .into_iter()
                                    .find(|alt| {
                                        alt.get(1).and_then(SexpNode::as_str) == Some(wanted)
                                    })
                                    .ok_or("undefined_pin_alternate")?;
                                let alt_electrical = alt
                                    .get(2)
                                    .and_then(SexpNode::as_str)
                                    .ok_or("invalid_pin_geometry")?;
                                let alt_shape = alt
                                    .get(3)
                                    .and_then(SexpNode::as_str)
                                    .ok_or("invalid_pin_geometry")?;
                                pin.electrical_type = alt_electrical.to_string();
                                shape = Some(alt_shape);
                            }
                            measured.include_pin(&pin, shape, transform, plot, title)
                        })(),
                        _ => continue,
                    };
                    measured.record(result);
                }
            }
            for text in pin_text_bounds(
                lib,
                instance,
                style,
                plot.pen,
                plot.label_ratios.text_offset,
                |number| match alternates.get(number) {
                    None => Some(PinNameChoice::Base),
                    Some(PlacedAlternate::Selected(name)) => Some(PinNameChoice::Alternate(name)),
                    Some(PlacedAlternate::Ambiguous | PlacedAlternate::Invalid) => None,
                },
            ) {
                let result = text.and_then(|text| {
                    if let Some(stacked) = text.stacked {
                        for line in stacked.lines {
                            measured.include_box(line, title)?;
                        }
                        for segment in stacked.braces {
                            measured.include_stroked_segment(
                                segment,
                                stacked.brace_stroke / 2.0,
                                title,
                            );
                        }
                        Ok(())
                    } else {
                        measured.include_box(text.run, title)
                    }
                });
                measured.record(result);
            }
        } else {
            measured.record(Err("invalid_symbol_body_style"));
        }
    } else {
        measured.record(Err("unresolved_symbol_bounds"));
    }
    if let Some(strokes) = dnp_strokes {
        for stroke in strokes {
            measured.include_stroked_segment(stroke, DNP_PEN_RADIUS_MM, title);
        }
    } else if dnp {
        measured.record(Err("dnp_marker_not_measured"));
    }
}

fn measure_text(
    node: &SexpNode,
    extent: TextExtent,
    title: SymbolBounds,
    measured: &mut Measurement,
) -> Result<(), &'static str> {
    check_text_extent(node, &extent)?;
    measured.include_box(extent.bounds, title)?;
    Ok(())
}

fn measure_item(
    node: &SexpNode,
    kind: &str,
    title: SymbolBounds,
    plot: &PlotSettings,
    measured: &mut Measurement,
) -> Result<(), &'static str> {
    let invalid = "invalid_item_geometry";
    let at = || {
        node.find("at")
            .and_then(SexpNode::finite_pair)
            .ok_or(invalid)
    };
    let bounds = match kind {
        "text" => match free_note_bounds_with_pen(node, plot.pen)? {
            None => return Ok(()),
            Some(bounds) => bounds,
        },
        "label" | "global_label" | "hierarchical_label" => {
            let label = match kind {
                "label" => LabelKind::NetLabel,
                "global_label" => LabelKind::GlobalLabel,
                _ => LabelKind::HierarchicalLabel,
            };
            let main = measure_label(node, label, title, plot, measured);
            measured.record(main.map(|_| ()));
            for field in node.find_all("property") {
                let name = field.get(1).and_then(SexpNode::as_str);
                if name == Some("Intersheetrefs") {
                    if plot.intersheet_refs {
                        measured.record(Err("unresolved_intersheet_references"));
                    }
                    continue;
                }
                let offset = label_field_offset(label, main);
                measure_label_field(field, offset, title, plot, measured);
            }
            if kind == "global_label" && plot.intersheet_refs {
                measured.record(Err("unresolved_intersheet_references"));
            }
            return Ok(());
        }
        "wire" | "bus" => {
            let points = node.find("pts").ok_or(invalid)?.find_all("xy");
            let [a, b] = points.as_slice() else {
                return Err(invalid);
            };
            measured.include_segment(
                (
                    a.finite_pair().ok_or(invalid)?,
                    b.finite_pair().ok_or(invalid)?,
                ),
                title,
            );
            return Ok(());
        }
        "bus_entry" => {
            let (x, y) = at()?;
            let (dx, dy) = node
                .find("size")
                .and_then(SexpNode::finite_pair)
                .ok_or(invalid)?;
            let width = width(node)?;
            let pen = if width == 0.0 {
                if plot.variable_wire_width {
                    measured.record(Err("bus_entry_netclass_width_not_measured"));
                    0.0
                } else {
                    plot.wire_width.max(0.0847) / 2.0
                }
            } else {
                pen_radius(node, plot)?
            };
            let end = (x + dx, y + dy);
            measured.include_stroked_segment(((x, y), end), pen, title);
            return Ok(());
        }
        "junction" => {
            let diameter = match node.find("diameter") {
                Some(value) => value
                    .get_f64(1)
                    .filter(|d| d.is_finite() && *d >= 0.0)
                    .ok_or(invalid)?,
                None => 0.0,
            };
            let (x, y) = at()?;
            let diameter = if diameter == 0.0 {
                plot.junction_diameter
            } else {
                diameter
            };
            let radius = if diameter <= 0.0001 {
                return Ok(());
            } else if plot.variable_wire_width {
                measured.record(Err("junction_netclass_width_not_measured"));
                diameter / 2.0
            } else {
                diameter.max(plot.min_junction_diameter) / 2.0
            };
            measured.include_circle((x, y), 0.0, radius, title);
            return Ok(());
        }
        "no_connect" => {
            let (x, y) = at()?;
            // KiCad plots a 48 mil cross with the usual 6 mil pen.
            let half_line = 1.2192 / 2.0;
            let pen = plot.pen / 2.0;
            for flip in [-1.0, 1.0] {
                measured.include_stroked_segment(
                    (
                        (x - half_line, y - flip * half_line),
                        (x + half_line, y + flip * half_line),
                    ),
                    pen,
                    title,
                );
            }
            return Ok(());
        }
        "circle" => {
            let center = node
                .find("center")
                .and_then(SexpNode::finite_pair)
                .ok_or(invalid)?;
            let radius = node
                .find_f64("radius")
                .filter(|r| r.is_finite() && *r > 0.0)
                .ok_or(invalid)?;
            let pen = pen_radius(node, plot)?;
            if patterned_stroke(node) || patterned_fill(node) {
                measured.include_uncertain_outline(
                    grow(SymbolBounds::spanning(center, center), radius + pen),
                    title,
                );
                return Ok(());
            }
            let hollow = node
                .find("fill")
                .and_then(|f| f.find_str("type"))
                .is_none_or(|fill| fill == "none");
            let inner = if hollow { (radius - pen).max(0.0) } else { 0.0 };
            measured.include_circle(center, inner, radius + pen, title);
            return Ok(());
        }
        "rectangle" | "polyline" | "arc" | "bezier" => {
            let b = saved_shape_bounds(node).ok_or(invalid)?;
            let pen = pen_radius(node, plot)?;
            let fill = node.find("fill").and_then(|f| f.find_str("type"));
            if patterned_stroke(node) || patterned_fill(node) {
                measured.include_uncertain_outline(grow(b, pen), title);
                return Ok(());
            }
            if kind == "rectangle" && fill.is_none_or(|f| f == "none") {
                measured.include_rect_edges(b, pen, title);
                return Ok(());
            }
            if kind == "rectangle" {
                return measured.include_box(grow(b, pen), title);
            }
            if kind == "polyline" && fill.is_none_or(|f| f == "none") {
                let vertices = node.find("pts").ok_or(invalid)?.find_all("xy");
                for pair in vertices.windows(2) {
                    let a = pair[0].finite_pair().ok_or(invalid)?;
                    let b = pair[1].finite_pair().ok_or(invalid)?;
                    measured.include_stroked_segment((a, b), pen, title);
                }
                return Ok(());
            }
            let bounds = grow(b, pen);
            let known_points = match kind {
                "arc" => ["start", "mid", "end"]
                    .into_iter()
                    .filter_map(|tag| node.find(tag).and_then(SexpNode::finite_pair))
                    .collect::<Vec<_>>(),
                "bezier" => {
                    let points = node.find("pts").ok_or(invalid)?.find_all("xy");
                    [points.first(), points.last()]
                        .into_iter()
                        .filter_map(|node| node?.finite_pair())
                        .collect()
                }
                _ => Vec::new(),
            };
            for p in known_points {
                measured.include_circle(p, 0.0, pen, title);
            }
            if bounds.interiors_intersect(title) {
                measured.record(Err("shape_title_block_intersection_not_measured"));
            }
            if kind == "bezier" {
                // Bezier control points enclose the curve but need not lie on it.
                if frame_overflow(bounds, measured.frame) != [0.0; 4] {
                    measured.record(Err("bezier_frame_intersection_not_measured"));
                }
                if measured.missing.is_empty() {
                    measured.include(bounds, false);
                }
                return Ok(());
            }
            measured.include(bounds, false);
            return Ok(());
        }
        "image" => {
            let (x, y) = at()?;
            let (w, h) = image::drawn_size(node, plot.legacy_image_size)?;
            SymbolBounds::spanning((x - w / 2.0, y - h / 2.0), (x + w / 2.0, y + h / 2.0))
        }
        "netclass_flag" | "directive_label" => {
            let flag = directive_flag_with_pen(node, plot.pen)?;
            for line in flag.lines {
                measured.include_stroked_segment(line, flag.stroke_radius, title);
            }
            if let Some((center, inner, outer)) = flag.head {
                measured.include_circle(center, inner, outer, title);
            }
            for field in node.find_all("property") {
                measure_label_field(field, Ok((0.0, 0.0)), title, plot, measured);
            }
            return Ok(());
        }
        "rule_area" => {
            // SCH_RULE_AREA::Plot closes the outline before it draws it.
            let mut points = rule_area_outline(node).ok_or(invalid)?;
            points.push(points[0]);
            let [outline] = node.find_all("polyline")[..] else {
                return Err(invalid);
            };
            let pen = pen_radius(outline, plot)?;
            if rule_area_fill_shows(outline) {
                let bounds = saved_shape_bounds(outline).ok_or(invalid)?;
                if bounds.interiors_intersect(title) {
                    measured.record(Err("shape_title_block_intersection_not_measured"));
                }
                measured.include(bounds, false);
            }
            if pen > 0.0 {
                for edge in points.windows(2) {
                    let edge = (edge[0], edge[1]);
                    if patterned_stroke(outline) {
                        let bounds = grow(SymbolBounds::spanning(edge.0, edge.1), pen);
                        measured.include_uncertain_outline(bounds, title);
                    } else {
                        measured.include_stroked_segment(edge, pen, title);
                    }
                }
            }
            return Ok(());
        }
        "sheet" | "text_box" => {
            let bounds = if kind == "text_box" && node.find("start").is_some() {
                SymbolBounds::spanning(
                    node.find("start")
                        .and_then(SexpNode::finite_pair)
                        .ok_or(invalid)?,
                    node.find("end")
                        .and_then(SexpNode::finite_pair)
                        .ok_or(invalid)?,
                )
            } else {
                let (x, y) = at()?;
                let (w, h) = node
                    .find("size")
                    .and_then(SexpNode::finite_pair)
                    .ok_or(invalid)?;
                SymbolBounds::spanning((x, y), (x + w, y + h))
            };
            let pen = pen_radius(node, plot)?;
            let fill = node.find("fill");
            let filled = fill.is_some_and(|fill| {
                fill.find_str("type").is_some_and(|kind| kind != "none")
                    || fill
                        .find("color")
                        .and_then(|color| color.get_f64(4))
                        .is_some_and(|alpha| alpha > 0.0)
            });
            if patterned_fill(node) {
                if bounds.interiors_intersect(title)
                    || frame_overflow(bounds, measured.frame) != [0.0; 4]
                {
                    measured.record(Err("patterned_fill_not_measured"));
                }
            } else if filled {
                measured.include_box(bounds, title)?;
            }
            if pen > 0.0 && patterned_stroke(node) {
                measured.include_uncertain_outline(grow(bounds, pen), title);
            } else if pen > 0.0 {
                measured.include_rect_edges(bounds, pen, title);
            }
            if kind == "text_box" {
                return include_optional(
                    measured,
                    unwrapped_text_box_bounds_with_plot(node, bounds, plot.text_plot()),
                    title,
                );
            }
            if node.find_str("dnp") == Some("yes") {
                measured.record(Err("dnp_marker_not_measured"));
            }
            for field in node.find_all("property") {
                let is_filename = matches!(
                    field.get(1).and_then(SexpNode::as_str),
                    Some("Sheetfile" | "Sheet file")
                );
                if is_filename {
                    measure_sheet_file_field(field, title, plot, measured);
                } else {
                    measure_saved_field(field, Ok((0.0, 0.0)), title, plot, measured);
                }
            }
            for pin in node.find_all("pin") {
                let result =
                    measure_label(pin, LabelKind::HierarchicalLabel, title, plot, measured);
                measured.record(result.map(|_| ()));
            }
            return Ok(());
        }
        _ => return Err("unsupported_item_type"),
    };
    measured.include_box(bounds, title)
}

pub(super) fn patterned_stroke(node: &SexpNode) -> bool {
    node.find("stroke")
        .and_then(|stroke| stroke.find_str("type"))
        .is_some_and(|kind| !matches!(kind, "default" | "solid"))
}

pub(super) fn patterned_fill(node: &SexpNode) -> bool {
    node.find("fill")
        .and_then(|fill| fill.find_str("type"))
        .is_some_and(|kind| !matches!(kind, "none" | "outline" | "background" | "color" | "solid"))
}

fn label_field_offset(
    kind: LabelKind,
    text_offset: Result<Point, &'static str>,
) -> Result<Point, &'static str> {
    // SCH_FIELD::Plot applies the main text displacement only to global labels.
    if kind == LabelKind::GlobalLabel {
        text_offset
    } else {
        Ok((0.0, 0.0))
    }
}

fn measure_label(
    node: &SexpNode,
    kind: LabelKind,
    title: SymbolBounds,
    plot: &PlotSettings,
    measured: &mut Measurement,
) -> Result<(f64, f64), &'static str> {
    let LabelPlacement {
        extent,
        field_offset,
        outline,
    } = label_placement_with_plot(node, kind, plot.label_ratios, plot.text_plot())
        .ok_or("invalid_item_geometry")?;
    let text = check_text_extent(node, &extent);
    if let Some(outline) = outline {
        // A hierarchical flag does not depend on the label string's width.
        if text.is_ok() || kind == LabelKind::HierarchicalLabel {
            measured.include_box(outline, title)?;
        }
    }
    let text = text.and_then(|()| measured.include_box(extent.run, title));
    measured.record(text);
    Ok(field_offset)
}

/// Whether `SCH_RULE_AREA::Plot` fills the area. It draws no hatching, and a fill
/// without a colour of its own is transparent.
fn rule_area_fill_shows(outline: &SexpNode) -> bool {
    let shows = |node: Option<&SexpNode>| {
        node.and_then(|node| node.find("color"))
            .and_then(|color| color.get_f64(4))
            .is_some_and(|alpha| alpha > 0.0)
    };
    let fill = outline.find("fill");
    match fill.and_then(|fill| fill.find_str("type")) {
        Some("background") => true,
        Some("color") => shows(fill),
        // KiCad loads this one as a fill in the outline's colour.
        Some("outline") => shows(outline.find("stroke")),
        _ => false,
    }
}

/// The names KiCad 10 loads as a label's Netclass field: its own and those older versions
/// saved, translated. One in any other script is refused as `unsupported_glyph`.
const NETCLASS_NAMES: [&str; 13] = [
    "Netclass",
    "Net Class",
    "Classe de xarxa",
    "Netklasse",
    "Netzklasse",
    "Clase de red",
    "Verkkoluokka",
    "Classe d'Equipot",
    "Kelas Net",
    "Nettklasse",
    "Klasy sieci",
    "Classes da rede",
    "Classe de Rede",
];

/// Measures a field of a label or directive label. KiCad draws a shown Netclass name in
/// the language of its user interface, which the sheet doesn't record.
fn measure_label_field(
    field: &SexpNode,
    offset: Result<Point, &'static str>,
    title: SymbolBounds,
    plot: &PlotSettings,
    measured: &mut Measurement,
) {
    let name = field.get(1).and_then(SexpNode::as_str);
    if flag(field, "show_name")
        && name.is_some_and(|name| NETCLASS_NAMES.contains(&name))
        && !matches!(
            saved_field_bounds_with_plot(field, (0.0, 0.0), plot.text_plot()),
            Ok(None)
        )
    {
        measured.record(Err("netclass_field_name_not_measured"));
        return;
    }
    measure_saved_field(field, offset, title, plot, measured);
}

/// Measures a hierarchical sheet's `Sheetfile` (or KiCad 6 `Sheet file`) field.
/// When `(show_name no)` is set, KiCad translates the `File: ` prefix into its UI
/// language, which the sheet does not record.
fn measure_sheet_file_field(
    field: &SexpNode,
    title: SymbolBounds,
    plot: &PlotSettings,
    measured: &mut Measurement,
) {
    let result = (|| {
        let Some(bounds) = sheet_file_field_bounds(field, plot.text_plot())? else {
            return Ok(());
        };
        if bounds.exact {
            return measured.include_box(bounds.possible, title);
        }
        if ![
            bounds.possible.min_x,
            bounds.possible.min_y,
            bounds.possible.max_x,
            bounds.possible.max_y,
        ]
        .into_iter()
        .all(f64::is_finite)
        {
            return Err("invalid_item_geometry");
        }
        if bounds.possible.interiors_intersect(title)
            || frame_overflow(bounds.possible, measured.frame) != [0.0; 4]
        {
            if let Some(guaranteed) = bounds.guaranteed {
                measured.include_box(guaranteed, title)?;
            }
            return Err("sheet_file_prefix_not_measured");
        }
        measured.include(bounds.possible, false);
        Ok(())
    })();
    measured.record(result);
}

/// Measures a field of a label, sheet or directive label at its saved position.
fn measure_saved_field(
    field: &SexpNode,
    offset: Result<Point, &'static str>,
    title: SymbolBounds,
    plot: &PlotSettings,
    measured: &mut Measurement,
) {
    let result = offset.and_then(|offset| {
        let bounds = saved_field_bounds_with_plot(field, offset, plot.text_plot());
        include_optional(measured, bounds, title)
    });
    measured.record(result);
}

fn include_optional(
    measured: &mut Measurement,
    bounds: Result<Option<SymbolBounds>, &'static str>,
    title: SymbolBounds,
) -> Result<(), &'static str> {
    if let Some(bounds) = bounds? {
        measured.include_box(bounds, title)?;
    }
    Ok(())
}

fn width(node: &SexpNode) -> Result<f64, &'static str> {
    match node.find("stroke").and_then(|stroke| stroke.find("width")) {
        Some(width) => width
            .get_f64(1)
            .filter(|w| w.is_finite())
            .ok_or("invalid_item_geometry"),
        None => Ok(0.0),
    }
}

fn pen_radius(node: &SexpNode, plot: &PlotSettings) -> Result<f64, &'static str> {
    shape_pen_radius(node, plot.pen)
}

pub(super) fn shape_pen_radius(node: &SexpNode, default_pen: f64) -> Result<f64, &'static str> {
    Ok(match width(node)? {
        0.0 => default_pen,
        positive @ 0.0.. => positive.max(0.0847),
        _ => 0.0, // KiCad uses a negative pen width to suppress the outline.
    } / 2.0)
}

pub(super) fn grow(bounds: SymbolBounds, radius: f64) -> SymbolBounds {
    SymbolBounds {
        min_x: bounds.min_x - radius,
        min_y: bounds.min_y - radius,
        max_x: bounds.max_x + radius,
        max_y: bounds.max_y + radius,
    }
}

fn from_bbox((min_x, min_y, max_x, max_y): Bbox) -> SymbolBounds {
    SymbolBounds {
        min_x,
        min_y,
        max_x,
        max_y,
    }
}

fn bbox_json(b: SymbolBounds) -> Value {
    json!({
        "x_min": round6(b.min_x), "y_min": round6(b.min_y),
        "x_max": round6(b.max_x), "y_max": round6(b.max_y)
    })
}

fn frame_overflow(bounds: SymbolBounds, frame: Bbox) -> [f64; 4] {
    let (l, t, r, b) = frame;
    [
        l - bounds.min_x,
        t - bounds.min_y,
        bounds.max_x - r,
        bounds.max_y - b,
    ]
    .map(|overflow| round6(overflow.max(0.0)))
}

fn violation(mut item: Value, bounds: SymbolBounds, intrudes: bool, frame: Bbox) -> Option<Value> {
    let [left, top, right, bottom] = frame_overflow(bounds, frame);
    if !intrudes && [left, top, right, bottom] == [0.0; 4] {
        return None;
    }
    item["frame_overflow_mm"] =
        json!({ "left": left, "top": top, "right": right, "bottom": bottom });
    item["title_block_intrusion"] = json!(intrudes);
    item["bounds"] = bbox_json(bounds);
    Some(item)
}

fn layout_item_kind(node: &SexpNode) -> Option<&str> {
    let kind = node.head()?;
    (!matches!(
        kind,
        "version"
            | "generator"
            | "generator_version"
            | "uuid"
            | "paper"
            | "title_block"
            | "page"
            | "lib_symbols"
            | "sheet_instances"
            | "symbol_instances"
            | "embedded_files"
            | "embedded_fonts"
            | "group"
            | "bus_alias"
    ))
    .then_some(kind)
}

fn measure_layout_item(
    node: &SexpNode,
    kind: &str,
    library: &[&SexpNode],
    frame: Bbox,
    title: SymbolBounds,
    plot: &PlotSettings,
) -> Measurement {
    let mut measured = Measurement {
        frame,
        ..Default::default()
    };
    let coverage = if kind == "symbol" {
        measure_symbol(node, library, title, plot, &mut measured)
    } else {
        measure_item(node, kind, title, plot, &mut measured)
    };
    measured.record(coverage);
    measured
}

pub(super) struct SheetBounds {
    area: DrawingArea,
    plot: PlotSettings,
}

impl SheetBounds {
    pub fn new(path: &Path, sheet: &SexpNode) -> Result<Self, &'static str> {
        let mut plot = PlotSettings::default();
        let (_, area) = drawing_area(path, sheet, &mut plot);
        // Block-order previews still require undecorated pins.
        plot.measure_pin_decorations = false;
        Ok(Self { area: area?, plot })
    }

    pub fn label_ratios(&self) -> LabelRatios {
        self.plot.label_ratios
    }

    pub fn item(
        &self,
        node: &SexpNode,
        library: &[&SexpNode],
    ) -> Result<Option<SymbolBounds>, &'static str> {
        let Some(kind) = layout_item_kind(node) else {
            return Ok(None);
        };
        // Block-order previews don't keep routes clear of any other kind.
        if !matches!(
            kind,
            "symbol"
                | "sheet"
                | "wire"
                | "bus"
                | "bus_entry"
                | "junction"
                | "no_connect"
                | "label"
                | "global_label"
                | "hierarchical_label"
                | "text"
                | "text_box"
                | "rectangle"
                | "polyline"
                | "arc"
                | "circle"
                | "bezier"
        ) {
            return Err("unsupported_item_type");
        }
        // Measure the drawing before placement, even when it starts outside
        // the usable page. The translated rectangle is checked by `conflict`.
        let frame = (
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::INFINITY,
        );
        let title = SymbolBounds::spanning(
            (f64::INFINITY, f64::INFINITY),
            (f64::INFINITY, f64::INFINITY),
        );
        let measured = measure_layout_item(node, kind, library, frame, title, &self.plot);
        if let Some(reason) = measured.missing.first() {
            return Err(reason);
        }
        // Block-order previews read connections from the saved Reference and unit.
        if kind == "symbol"
            && let Some(saved) = symbol_instance(node)
        {
            let shown = placements(node, &saved, &self.plot.sheet_paths);
            for (reference, unit) in shown.iter().flatten() {
                if *unit != saved.unit {
                    return Err(UNIT_NOT_MEASURED);
                }
                if *reference != saved.reference {
                    return Err(REFERENCE_NOT_MEASURED);
                }
            }
        }
        // Block-order previews still refuse parts marked do-not-populate.
        if node.find_str("dnp") == Some("yes") {
            return Err("dnp_marker_not_measured");
        }
        Ok(measured.bounds)
    }

    pub fn conflict(&self, bounds: SymbolBounds) -> Option<&'static str> {
        if frame_overflow(bounds, self.area.frame) != [0.0; 4] {
            Some("page frame")
        } else if bounds.interiors_intersect(from_bbox(self.area.title_block)) {
            Some("title block")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests;
