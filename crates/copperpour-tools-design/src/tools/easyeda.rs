//! EasyEDA / JLCPCB symbol and footprint importer.
//!
//! Downloads symbols and footprints from the public EasyEDA component API by LCSC part
//! number, converts them to KiCad 10 format (`.kicad_sym` and `.kicad_mod`), registers
//! both in the project's library tables (`sym-lib-table` and `fp-lib-table`), and optionally
//! places the component directly into a schematic.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::mcp::error::ToolErrorKind;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::footprint_graphics::{Fill, FootprintGraphic, GraphicsMode, Point, validate_stroke};
use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::tools::{ToolContext, invalid_arg, opt_bool_flag, opt_f64, opt_str, require_str};

// The EasyEDA download moved to `sourcing::easyeda` (#209).
use crate::sourcing::easyeda::{fetch_easyeda_3d_assets, fetch_easyeda_bundle};

#[path = "easyeda_body_outline.rs"]
mod body_outline;

#[path = "easyeda_coverage.rs"]
mod footprint_coverage;

#[path = "easyeda_region_contour.rs"]
mod region_contour;
use footprint_coverage::{Coverage, Omission};

pub(crate) const EASYEDA_ATTRIBUTION: &str =
    "JLCEDA/EasyEDA Official Library (https://easyeda.com / https://lceda.cn/)";

/// Sanitize component or footprint name for use in KiCad identifiers and filenames.
pub(crate) fn sanitize_name(name: &str) -> String {
    let sanitized: String = name
        .chars()
        .map(|c| match c {
            ' ' | ':' | '/' | '\\' | '"' | '\'' | '<' | '>' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect();
    let trimmed = sanitized.trim_matches('_');
    if trimmed.is_empty() {
        "Part".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Convert an EasyEDA electrical type code to a KiCad electrical type string.
fn easyeda_pin_type(code: &str) -> &'static str {
    match code {
        "1" => "input",
        "2" => "output",
        "3" => "bidirectional",
        "4" => "power_in",
        // 0 and unspecified map to passive to prevent noisy ERC warnings in KiCad
        _ => "passive",
    }
}

/// Convert an EasyEDA pin rotation angle to a KiCad pin angle in degrees.
/// EasyEDA pin rotation convention is offset by 180° from KiCad's pin orientation convention:
/// - 180° (pin on left edge entering body going East) -> KiCad 0° (angle 0, pointing right towards body)
/// - 0° (pin on right edge entering body going West) -> KiCad 180° (angle 180, pointing left towards body)
/// - 270° (pin on bottom edge entering body going North) -> KiCad 90° (angle 90, pointing up towards body)
/// - 90° (pin on top edge entering body going South) -> KiCad 270° (angle 270, pointing down towards body)
pub(crate) fn easyeda_pin_angle(rot: &str) -> f64 {
    let rot_deg: f64 = rot.parse().unwrap_or(0.0);
    (180.0 + rot_deg).rem_euclid(360.0)
}

/// Convert an EasyEDA pin rotation angle to a KiCad pin orientation name.
fn easyeda_pin_orientation(rot: &str) -> &'static str {
    match rot {
        "0" => "left",
        "90" => "down",
        "180" => "right",
        "270" => "up",
        _ => "right",
    }
}

/// Parse symbol pins from EasyEDA shape array.
pub(crate) fn parse_easyeda_symbol_pins(
    shapes: &[serde_json::Value],
    head_x: f64,
    head_y: f64,
) -> Vec<serde_json::Value> {
    let mut pins = Vec::new();

    for shape_val in shapes {
        let Some(s) = shape_val.as_str() else {
            continue;
        };
        if !s.starts_with("P~") {
            continue;
        }

        let parts: Vec<&str> = s.split("^^").collect();
        if parts.is_empty() {
            continue;
        }
        let p0: Vec<&str> = parts[0].split('~').collect();
        if p0.len() < 7 {
            continue;
        }

        let elec_type = easyeda_pin_type(p0[2]);
        let fallback_num = p0[3];
        let raw_x: f64 = p0[4].parse().unwrap_or(0.0);
        let raw_y: f64 = p0[5].parse().unwrap_or(0.0);
        let rot = p0[6];

        // EasyEDA coordinates: 10 mil units relative to head canvas origin.
        // KiCad symbol coordinates: mm, with Y inverted (growing upwards).
        let kicad_x = (raw_x - head_x) * 0.254;
        let kicad_y = (head_y - raw_y) * 0.254;

        // Snap to KiCad's standard 1.27 mm symbol grid.
        let snap_x = (kicad_x / 1.27).round() * 1.27;
        let snap_y = (kicad_y / 1.27).round() * 1.27;

        // Pin name from part3
        let pin_name = if parts.len() > 3 {
            let p3: Vec<&str> = parts[3].split('~').collect();
            if p3.len() > 4 && !p3[4].is_empty() {
                p3[4]
            } else {
                "~"
            }
        } else {
            "~"
        };

        // Pin number from part4, falling back to part0
        let pin_num = if parts.len() > 4 {
            let p4: Vec<&str> = parts[4].split('~').collect();
            if p4.len() > 4 && !p4[4].is_empty() {
                p4[4]
            } else {
                fallback_num
            }
        } else {
            fallback_num
        };

        let angle = easyeda_pin_angle(rot);

        pins.push(json!({
            "number": pin_num,
            "name": pin_name,
            "type": elec_type,
            "electrical_type": elec_type,
            "x": snap_x,
            "y": snap_y,
            "angle": angle,
            "orientation": easyeda_pin_orientation(rot),
            "length": 2.54
        }));
    }

    pins
}

/// Parse symbol body graphics (rectangles, circles/ellipses) from EasyEDA shape array.
pub(crate) fn parse_easyeda_symbol_graphics(
    shapes: &[serde_json::Value],
    head_x: f64,
    head_y: f64,
) -> Vec<serde_json::Value> {
    let mut graphics = Vec::new();
    let snap = |val: f64| (val / 1.27).round() * 1.27;

    for shape_val in shapes {
        let Some(s) = shape_val.as_str() else {
            continue;
        };

        if s.starts_with("R~") {
            let parts: Vec<&str> = s.split('~').collect();
            if parts.len() < 7 {
                continue;
            }
            let raw_x: f64 = parts[1].parse().unwrap_or(0.0);
            let raw_y: f64 = parts[2].parse().unwrap_or(0.0);
            let raw_w: f64 = parts[5].parse().unwrap_or(0.0);
            let raw_h: f64 = parts[6].parse().unwrap_or(0.0);

            let sx = snap((raw_x - head_x) * 0.254);
            let sy = snap((head_y - raw_y) * 0.254);
            let ex = snap((raw_x + raw_w - head_x) * 0.254);
            let ey = snap((head_y - (raw_y + raw_h)) * 0.254);

            graphics.push(json!({
                "type": "rect",
                "start": { "x": sx, "y": sy },
                "end": { "x": ex, "y": ey },
                "stroke_width_mm": 0.254,
                "fill": "background"
            }));
        } else if s.starts_with("E~") || s.starts_with("C~") {
            let parts: Vec<&str> = s.split('~').collect();
            if parts.len() < 4 {
                continue;
            }
            let raw_x: f64 = parts[1].parse().unwrap_or(0.0);
            let raw_y: f64 = parts[2].parse().unwrap_or(0.0);
            let raw_r: f64 = parts[3].parse().unwrap_or(1.0);

            let cx = (raw_x - head_x) * 0.254;
            let cy = (head_y - raw_y) * 0.254;
            let r = (raw_r * 0.254).max(0.1);

            let fill = if parts.len() > 8 && parts[8] != "none" && !parts[8].is_empty() {
                "outline"
            } else {
                "none"
            };

            // Deduplicate if identical circle already added
            let already_exists = graphics.iter().any(|g| {
                g["type"] == "circle"
                    && (g["center"]["x"].as_f64().unwrap_or(0.0) - cx).abs() < 1e-4
                    && (g["center"]["y"].as_f64().unwrap_or(0.0) - cy).abs() < 1e-4
            });

            if !already_exists {
                graphics.push(json!({
                    "type": "circle",
                    "center": { "x": cx, "y": cy },
                    "radius_mm": r,
                    "stroke_width_mm": 0.254,
                    "fill": fill
                }));
            }
        }
    }

    graphics
}

/// Parse footprint pads from EasyEDA shape array.
fn parse_easyeda_footprint_pads(
    shapes: &[serde_json::Value],
    pkg_head_x: f64,
    pkg_head_y: f64,
    coverage: &mut Coverage,
) -> Vec<serde_json::Value> {
    let mut pads = Vec::new();

    for (index, shape_val) in shapes.iter().enumerate() {
        let Some(s) = shape_val.as_str() else {
            continue;
        };
        if let Some(fields) = s.strip_prefix("HOLE~") {
            if let Some(hole) = parse_easyeda_footprint_hole(fields, pkg_head_x, pkg_head_y) {
                pads.push(hole);
                coverage.convert(index);
            } else {
                coverage.omit(index, Omission::MalformedRecord);
            }
            continue;
        }
        if matches!(s, "PAD" | "HOLE") {
            coverage.omit(index, Omission::MalformedRecord);
        }
        if !s.starts_with("PAD~") {
            continue;
        }

        let parts: Vec<&str> = s.split('~').collect();
        if parts.len() < 9 {
            coverage.omit(index, Omission::MalformedRecord);
            continue;
        }

        let shape_str = parts[1];
        let raw_x: f64 = parts[2].parse().unwrap_or(0.0);
        let raw_y: f64 = parts[3].parse().unwrap_or(0.0);
        let raw_w: f64 = parts[4].parse().unwrap_or(0.0);
        let raw_h: f64 = parts[5].parse().unwrap_or(0.0);
        let layer_id = parts[6];
        let pad_num = parts[8];
        let drill_rad: f64 = parts.get(9).and_then(|v| v.parse().ok()).unwrap_or(0.0);
        let rot: f64 = parts.get(11).and_then(|v| v.parse().ok()).unwrap_or(0.0);

        // Footprint coordinates: mm, centered relative to pkg canvas origin.
        // Both KiCad footprint and EasyEDA footprint have Y positive downwards.
        let x = (raw_x - pkg_head_x) * 0.254;
        let y = (raw_y - pkg_head_y) * 0.254;
        let w = raw_w * 0.254;
        let h = raw_h * 0.254;

        let is_tht = layer_id == "11" || layer_id == "MULTIPLAYER" || drill_rad > 0.0;
        let shape = match shape_str {
            "RECT" => "rect",
            "OVAL" => "oval",
            "ELLIPSE" => "circle",
            _ => "rect",
        };

        let (pad_type, layers) = if is_tht {
            ("thru_hole", vec!["*.Cu", "*.Mask"])
        } else if layer_id == "2" {
            ("smd", vec!["B.Cu", "B.Paste", "B.Mask"])
        } else {
            ("smd", vec!["F.Cu", "F.Paste", "F.Mask"])
        };

        let mut pad = json!({
            "number": pad_num,
            "type": pad_type,
            "shape": shape,
            "x": (x * 1000.0).round() / 1000.0,
            "y": (y * 1000.0).round() / 1000.0,
            "width": (w * 1000.0).round() / 1000.0,
            "height": (h * 1000.0).round() / 1000.0,
            "layers": layers,
            "rotation": rot
        });

        if is_tht && drill_rad > 0.0 {
            let drill_dia = (drill_rad * 2.0 * 0.254 * 1000.0).round() / 1000.0;
            pad["drill"] = json!(drill_dia);
        }

        pads.push(pad);
        coverage.convert(index);
    }

    pads
}

fn parse_easyeda_footprint_hole(
    fields: &str,
    origin_x: f64,
    origin_y: f64,
) -> Option<serde_json::Value> {
    let mut fields = fields.split('~');
    let x = fields.next()?.parse::<f64>().ok()?;
    let y = fields.next()?.parse::<f64>().ok()?;
    let radius = fields.next()?.parse::<f64>().ok()?;

    let to_mm = |units: f64| (units * 0.254 * 1000.0).round() / 1000.0;
    let x = to_mm(x - origin_x);
    let y = to_mm(y - origin_y);
    // Standalone footprint HOLE stores a radius in 10 mil units, as in KiCad's
    // EasyEDA importer (pcb_io_easyeda_parser.cpp). KiCad drills use diameter.
    let diameter = to_mm(radius * 2.0);
    if !x.is_finite() || !y.is_finite() || !diameter.is_finite() || diameter <= 0.0 {
        return None;
    }

    Some(json!({
        "number": "",
        "type": "np_thru_hole",
        "shape": "circle",
        "x": x,
        "y": y,
        "width": diameter,
        "height": diameter,
        "drill": diameter
    }))
}

fn footprint_graphics_layer(layer: &str) -> Option<&'static str> {
    match layer {
        "3" => Some("F.SilkS"),
        "4" => Some("B.SilkS"),
        "12" | "50" | "99" => Some("F.Fab"),
        _ => None,
    }
}

/// The lead and marking layers have KiCad destinations, but the importer
/// writes only lead regions and marking circles there.
fn unwritten_graphic(layer: &str) -> Omission {
    if matches!(layer, "100" | "101") {
        Omission::UnsupportedRecord
    } else {
        Omission::UnmappableLayer
    }
}

/// Build and validate batches before replacing either library file.
fn parse_easyeda_graphics(
    shapes: &[serde_json::Value],
    pkg_head_x: f64,
    pkg_head_y: f64,
    coverage: &mut Coverage,
) -> Result<BTreeMap<&'static str, Vec<FootprintGraphic>>, String> {
    let mm = |units: f64| (units * 254.0).round() / 1000.0;
    let point = |x: f64, y: f64| Point {
        x: mm(x - pkg_head_x),
        y: mm(y - pkg_head_y),
    };
    let mut by_layer = BTreeMap::<_, Vec<_>>::new();
    let mut add = |layer, mut graphic: FootprintGraphic| -> Result<(), String> {
        graphic
            .validate_and_normalize()
            .map_err(|reason| format!("Invalid footprint graphics on {layer}: {reason}"))?;
        by_layer.entry(layer).or_default().push(graphic);
        Ok(())
    };

    for (index, record) in shapes.iter().enumerate() {
        let Some(record) = record.as_str() else {
            continue;
        };
        let parts: Vec<_> = record.split('~').collect();
        match parts.as_slice() {
            ["TRACK", width, source_layer, _, path, ..] => {
                let Some(layer) = footprint_graphics_layer(source_layer) else {
                    coverage.omit(index, unwritten_graphic(source_layer));
                    continue;
                };
                let invalid = || format!("Invalid TRACK geometry on {layer}");
                let width = width.parse().map(mm).map_err(|_| invalid())?;
                validate_stroke(width, None)
                    .map_err(|reason| format!("{}: {reason}", invalid()))?;
                let coords = path
                    .split_whitespace()
                    .map(str::parse::<f64>)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| invalid())?;
                let (points, []) = coords.as_chunks::<2>() else {
                    return Err(invalid());
                };
                if points.len() < 2 {
                    return Err(invalid());
                }
                let points = points.iter().map(|&[x, y]| point(x, y)).collect::<Vec<_>>();
                for &point in &points {
                    point
                        .validate("TRACK point")
                        .map_err(|reason| format!("{}: {reason}", invalid()))?;
                }
                coverage.omit(index, Omission::MalformedRecord);
                for &[start, end] in points.array_windows() {
                    if start != end {
                        coverage.convert(index);
                        add(
                            layer,
                            FootprintGraphic::Line {
                                start,
                                end,
                                stroke_width_mm: width,
                            },
                        )?;
                    }
                }
            }
            // A truncated TRACK on a mapped layer would otherwise drop out of
            // the batch that replaces that layer's generated graphics.
            ["TRACK", _, layer, ..] => {
                if let Some(layer) = footprint_graphics_layer(layer) {
                    return Err(format!("Invalid TRACK geometry on {layer}"));
                }
                coverage.omit(index, Omission::MalformedRecord);
            }
            ["CIRCLE", x, y, radius, width, source_layer, ..] => {
                let marking = *source_layer == "101";
                let layer = if marking {
                    Some("User.5")
                } else {
                    footprint_graphics_layer(source_layer)
                };
                let Some(layer) = layer else {
                    coverage.omit(index, unwritten_graphic(source_layer));
                    continue;
                };
                let converted = (|| {
                    let (Ok(x), Ok(y), Ok(radius), Ok(width)) =
                        (x.parse(), y.parse(), radius.parse(), width.parse())
                    else {
                        return Err(format!("Invalid CIRCLE geometry on {layer}"));
                    };
                    add(
                        layer,
                        FootprintGraphic::Circle {
                            stroke_width_mm: mm(width),
                            center: point(x, y),
                            radius_mm: mm(radius),
                            fill: Fill::None,
                        },
                    )
                })();
                match converted {
                    Ok(()) => coverage.convert(index),
                    Err(_) if marking => coverage.omit(index, Omission::MalformedRecord),
                    Err(reason) => return Err(reason),
                }
            }
            ["SOLIDREGION", "100", "", path, "solid", ..] => {
                let Some(points) = region_contour::parse_contour(path, [pkg_head_x, pkg_head_y])
                else {
                    coverage.omit(index, Omission::UnsupportedGeometry);
                    continue;
                };
                add(
                    "User.4",
                    FootprintGraphic::Poly {
                        points: points.into_iter().map(|(x, y)| Point { x, y }).collect(),
                        stroke_width_mm: 0.0,
                        fill: Fill::Solid,
                    },
                )?;
                coverage.convert(index);
            }
            ["SOLIDREGION", "100", _, _, _, ..] => {
                coverage.omit(index, Omission::UnsupportedGeometry);
            }
            ["SOLIDREGION", "100", ..] => coverage.omit(index, Omission::MalformedRecord),
            ["TRACK" | "CIRCLE", ..] => coverage.omit(index, Omission::MalformedRecord),
            _ => {}
        }
    }

    Ok(by_layer)
}

fn import_plan_blocked(reason: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "import_jlcpcb_part".to_string(),
            reasons: vec![reason.clone()],
        },
        reason,
    )
}

/// Handler for the `import_jlcpcb_part` tool.
pub(crate) async fn handle_import_jlcpcb_part(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    handle_import_jlcpcb_part_with_fetch(args, ctx, |uuid| async move {
        fetch_easyeda_3d_assets(&uuid).await
    })
    .await
}

async fn handle_import_jlcpcb_part_with_fetch<F, Fut>(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
    fetch_model: F,
) -> anyhow::Result<CallToolResult>
where
    F: FnOnce(String) -> Fut + Send,
    Fut: std::future::Future<Output = anyhow::Result<crate::sourcing::easyeda::Easyeda3dAssets>>
        + Send,
{
    let project_dir = match args["project_dir"].as_str() {
        Some(d) => PathBuf::from(d),
        None => match &ctx.config.project_dir {
            Some(d) => d.clone(),
            None => {
                return Ok(invalid_arg(
                    "project_dir",
                    "Missing 'project_dir' parameter and no server default is configured",
                ));
            }
        },
    };

    if !project_dir.is_dir() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&project_dir),
            format!("Project directory not found: {}", project_dir.display()),
        ));
    }

    let lcsc_id = match require_str(args, "lcsc_id") {
        Ok(v) => v.trim(),
        Err(e) => return Ok(e),
    };

    let include_3d = match opt_bool_flag(args, "include_3d") {
        Ok(v) => v.unwrap_or(false),
        Err(e) => return Ok(e),
    };

    if lcsc_id.is_empty() {
        return Ok(invalid_arg("lcsc_id", "LCSC part number cannot be empty"));
    }

    let library_name = opt_str(args, "library_name").unwrap_or("jlcpcb");
    let bundle = match fetch_easyeda_bundle(lcsc_id).await {
        Ok(b) => b,
        Err(e) => {
            return Ok(import_plan_blocked(format!(
                "Failed to fetch part '{lcsc_id}': {e}"
            )));
        }
    };

    // Extract symbol metadata
    let sym_head = &bundle["dataStr"]["head"];
    let sym_c_para = &sym_head["c_para"];

    let mpn = sym_c_para["Manufacturer Part"]
        .as_str()
        .or_else(|| sym_c_para["name"].as_str())
        .or_else(|| bundle["title"].as_str())
        .unwrap_or(lcsc_id);

    let manufacturer = sym_c_para["Manufacturer"].as_str().unwrap_or("");
    let jlc_class = sym_c_para["JLCPCB Part Class"].as_str().unwrap_or("");
    let raw_pre = sym_c_para["pre"].as_str().unwrap_or("U?");
    let ref_prefix = raw_pre.trim_end_matches('?');
    let ref_prefix = if ref_prefix.is_empty() {
        "U"
    } else {
        ref_prefix
    };

    let description = bundle["description"]
        .as_str()
        .unwrap_or_else(|| sym_c_para["name"].as_str().unwrap_or(mpn));

    let pkg_head = &bundle["packageDetail"]["dataStr"]["head"];
    let pkg_c_para = &pkg_head["c_para"];

    // Preferred verified PDF URL from EasyEDA packageDetail
    let mut datasheet_url = pkg_c_para["link"].as_str().unwrap_or("").to_string();
    // Without one from EasyEDA, the local catalog's; the response says what
    // the catalog gave.
    let mut lcsc_catalog = None;
    if datasheet_url.is_empty() {
        let catalog = crate::sourcing::LcscCatalog::resolve(args, ctx);
        let lookup = catalog.part_info(lcsc_id);
        lcsc_catalog = Some(lookup.report(&catalog));
        if let crate::sourcing::Lookup::Read(Some(info)) = lookup {
            datasheet_url = info.datasheet;
        }
    }

    let raw_pkg_name = pkg_c_para["package"]
        .as_str()
        .or_else(|| bundle["packageDetail"]["title"].as_str())
        .unwrap_or("Footprint");

    let symbol_name = sanitize_name(mpn);
    let footprint_name = sanitize_name(raw_pkg_name);

    let sym_head_x = sym_head["x"].as_f64().unwrap_or(0.0);
    let sym_head_y = sym_head["y"].as_f64().unwrap_or(0.0);

    let sym_shapes = bundle["dataStr"]["shape"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let pins = parse_easyeda_symbol_pins(&sym_shapes, sym_head_x, sym_head_y);

    if pins.is_empty() {
        return Ok(import_plan_blocked(format!(
            "No symbol pins could be parsed for part '{lcsc_id}'"
        )));
    }

    let pkg_head_x = pkg_head["x"].as_f64().unwrap_or(0.0);
    let pkg_head_y = pkg_head["y"].as_f64().unwrap_or(0.0);

    let pkg_data = &bundle["packageDetail"]["dataStr"];
    let pkg_shapes = pkg_data["shape"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut coverage = Coverage::new(pkg_shapes);
    let pads = parse_easyeda_footprint_pads(pkg_shapes, pkg_head_x, pkg_head_y, &mut coverage);

    // Mechanical holes alone are not a footprint the symbol pins can land on.
    if pads.iter().all(|pad| pad["type"] == "np_thru_hole") {
        return Ok(import_plan_blocked(format!(
            "No footprint pads could be parsed for part '{lcsc_id}'"
        )));
    }

    let footprint_graphics =
        match parse_easyeda_graphics(pkg_shapes, pkg_head_x, pkg_head_y, &mut coverage) {
            Ok(graphics) => graphics,
            Err(reason) => return Ok(import_plan_blocked(reason)),
        };

    let (mut source_body, mut body_report, mut body_fallback) = match body_outline::parse(
        pkg_shapes,
        [pkg_head_x, pkg_head_y],
        &mut coverage,
    ) {
        body_outline::BodyOutline::Absent => (None, None, Some("no_source_body")),
        body_outline::BodyOutline::Rectangle { record, corners } => (
            Some((
                record,
                crate::tools::library::SourceBody {
                    corners,
                    layer: "F.Fab",
                    written: false,
                },
            )),
            None,
            None,
        ),
        body_outline::BodyOutline::Unsupported { record_count } => (
            None,
            Some(json!({
                "status": "unsupported",
                "source_layer": 99,
                "record_count": record_count,
                "reason": "expected one solid axis-aligned rectangle drawn with absolute M and L segments and a closing Z"
            })),
            Some("unsupported_source_body"),
        ),
    };

    // 1. Create Symbol Library and Symbol
    let sym_lib_path = project_dir.join(format!("{library_name}.kicad_sym"));
    let symbol_desc = format!("{} [Source: {}]", description, EASYEDA_ATTRIBUTION);
    let footprint_id = format!("{library_name}:{footprint_name}");

    let mut removed = false;
    if sym_lib_path.is_file() {
        let deletion = crate::tools::library::handle_delete_symbol(
            &json!({
                "library_path": sym_lib_path.display().to_string(),
                "symbol_name": symbol_name
            }),
            ctx,
        )
        .await?;
        if deletion.is_error {
            // We supplied a string, so only an absent symbol fails this field.
            let error = &body_of(&deletion)["error"];
            if error["kind"] != "invalid_argument" || error["field"] != "symbol_name" {
                return Ok(deletion);
            }
        } else {
            removed = true;
        }
        #[cfg(test)]
        tests::apply_import_fault("before_create", &sym_lib_path);
    }

    let sym_graphics = parse_easyeda_symbol_graphics(&sym_shapes, sym_head_x, sym_head_y);

    let mut sym_args = json!({
        "library_path": sym_lib_path.display().to_string(),
        "name": symbol_name,
        "reference_prefix": ref_prefix,
        "value": mpn,
        "footprint": footprint_id,
        "datasheet": datasheet_url,
        "description": symbol_desc,
        "pins": pins,
        "fields": {
            "LCSC": lcsc_id,
            "MPN": mpn,
            "Manufacturer": manufacturer,
            "JLCPCB_Class": jlc_class
        }
    });

    if !sym_graphics.is_empty() {
        sym_args["graphics"] = json!(sym_graphics);
    }

    let sym_res = crate::tools::library::handle_create_symbol(&sym_args, ctx).await?;
    if sym_res.is_error {
        if removed {
            let mut body = body_of(&sym_res);
            body["message"] = json!(format!(
                "Removed symbol '{symbol_name}' from '{}'. Inspect the library before retrying. {}",
                sym_lib_path.display(),
                body["message"].as_str().unwrap_or_default()
            ));
            return Ok(CallToolResult::error(body.to_string()));
        }
        return Ok(sym_res);
    }

    // 2. Create Footprint Library and Footprint
    let fp_lib_dir = project_dir.join(format!("{library_name}.pretty"));
    let _ = tokio::fs::create_dir_all(&fp_lib_dir).await;
    let fp_path = fp_lib_dir.join(format!("{footprint_name}.kicad_mod"));

    let fp_desc = format!("{} [Source: {}]", raw_pkg_name, EASYEDA_ATTRIBUTION);

    let fp_args = json!({
        "output": fp_path.display().to_string(),
        "name": footprint_name,
        "description": fp_desc,
        "pads": pads,
        "fab_reference": false,
        "replace_existing": true
    });

    // Standalone holes are mechanical, so they leave the courtyard on the
    // copper pad sides.
    let mut verified_footprint = String::new();
    let fp_res = crate::tools::library::create_footprint_with_source(
        &fp_args,
        crate::tools::library::CourtyardSides::CopperPads,
        Some(&mut verified_footprint),
        source_body.as_mut().map(|(_, body)| body),
    )
    .await?;
    if fp_res.is_error {
        let mut body = body_of(&fp_res);
        if body["error"]["kind"] == "file_not_found" {
            body["message"] = json!(format!(
                "Symbol '{symbol_name}' was written to '{}', but the footprint was not replaced. \
                 Inspect the symbol before retrying the import. {}",
                sym_lib_path.display(),
                body["message"].as_str().unwrap_or_default()
            ));
            return Ok(import_partial_failure(body, &sym_lib_path, None, None));
        }
        return Ok(fp_res);
    }
    // Report the layer the footprint writer used for the source body.
    if let Some((record, body)) = source_body {
        body_report = Some(if body.written {
            coverage.convert(record);
            json!({"status": "converted", "source_layer": 99, "layer": body.layer})
        } else {
            coverage.omit(record, Omission::UnsupportedGeometry);
            body_fallback = Some("unsupported_source_body");
            json!({
                "status": "unsupported",
                "source_layer": 99,
                "record_count": 1,
                "reason": "every copper pad is on the back, so the generated outline is on B.Fab; layer-99 artwork maps to F.Fab"
            })
        });
    }

    let mut applied_layers = Vec::new();
    let mut batches = footprint_graphics.into_iter();
    while let Some((layer, graphics)) = batches.next() {
        #[cfg(test)]
        tests::apply_import_fault(layer, &fp_path);
        // Keep generated silk visible until the same write installs its
        // source replacement. Append fabrication art alongside the outline.
        let mode = if matches!(layer, "F.SilkS" | "B.SilkS") {
            GraphicsMode::Replace
        } else {
            GraphicsMode::Append
        };
        let failure = match super::footprint_graphics::write_graphics_to_revision(
            &fp_path,
            &mut verified_footprint,
            layer,
            mode,
            &graphics,
        ) {
            Ok(failure) => failure,
            Err(error) => Some(graphics_write_error(error)),
        };
        if let Some(result) = failure {
            let mut body = body_of(&result);
            let uncertain = body["error"]["kind"] == "mutation_outcome_uncertain";
            body["footprint_graphics"] = json!({
                "stage": "write_footprint_graphics",
                "status": if uncertain { "uncertain" } else { "partial" },
                "layer": layer,
                "applied_layers": applied_layers,
                "unattempted_layers": batches.map(|(layer, _)| layer).collect::<Vec<_>>(),
                "recovery": "Inspect the reported library files and verify their graphics before retrying."
            });
            return Ok(import_partial_failure(
                body,
                &sym_lib_path,
                Some(&fp_path),
                body_report.as_ref(),
            ));
        }
        applied_layers.push(layer);
    }

    // 3. Register symbol and footprint libraries in project tables
    let _ = crate::tools::library::handle_register_symbol_library(
        &json!({
            "library_path": format!("${{KIPRJMOD}}/{library_name}.kicad_sym"),
            "nickname": library_name,
            "scope": "project",
            "project": project_dir.display().to_string(),
            "replace_existing": true
        }),
        ctx,
    )
    .await;

    let _ = crate::tools::library::handle_register_footprint_library(
        &json!({
            "library_path": format!("${{KIPRJMOD}}/{library_name}.pretty"),
            "nickname": library_name,
            "scope": "project",
            "project": project_dir.display().to_string(),
            "replace_existing": true
        }),
        ctx,
    )
    .await;

    // A failed requested model import is partial: library files already exist,
    // but schematic placement has not started. Preserve the original error kind.
    let model_3d_report = if include_3d {
        match attach_easyeda_3d_model_with(
            pkg_shapes,
            [pkg_head_x, pkg_head_y],
            &project_dir,
            &footprint_name,
            &fp_path,
            fetch_model,
            |args| async move {
                crate::tools::footprint_models::handle_set_footprint_models(&args, ctx).await
            },
        )
        .await
        {
            Ok(report) => Some(report),
            Err(result) => {
                return Ok(import_partial_failure(
                    body_of(&result),
                    &sym_lib_path,
                    Some(&fp_path),
                    body_report.as_ref(),
                ));
            }
        }
    } else {
        None
    };

    let lib_id = format!("{library_name}:{symbol_name}");

    // 4. Optional immediate placement onto schematic
    let mut placement_readback = None;
    if let (Some(sch_path), Some(x), Some(y)) = (
        args["schematic"].as_str(),
        opt_f64(args, "x"),
        opt_f64(args, "y"),
    ) {
        let mut place_args = json!({
            "schematic": sch_path,
            "lib_id": lib_id,
            "x": x,
            "y": y,
            "footprint": footprint_id,
            "lcsc_id": lcsc_id
        });
        if let Some(reference) = opt_str(args, "reference") {
            place_args["reference"] = json!(reference);
        }
        if let Some(val) = opt_str(args, "value") {
            place_args["value"] = json!(val);
        }
        if let Ok(placed) =
            crate::tools::sch_components::handle_add_schematic_component(&place_args, ctx).await
            && !placed.is_error
            && let Some(ToolContent::Text { text }) = placed.content.first()
            && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text)
        {
            placement_readback = Some(parsed);
        }
    }

    let mut body = json!({
        "success": true,
        "lcsc_id": lcsc_id,
        "mpn": mpn,
        "manufacturer": manufacturer,
        "lib_id": lib_id,
        "footprint_id": footprint_id,
        "symbol_path": sym_lib_path.display().to_string(),
        "footprint_path": fp_path.display().to_string(),
        "datasheet_url": datasheet_url,
        "source_attribution": EASYEDA_ATTRIBUTION
    });

    body["footprint_coverage"] = coverage.report(
        pkg_shapes,
        &pkg_data["layers"],
        &verified_footprint,
        body_fallback,
    );
    if let Some(report) = body_report {
        body["footprint_body_outline"] = report;
    }
    if let Some(placement) = placement_readback {
        body["placement"] = placement;
    }
    if let Some(report) = lcsc_catalog {
        body["lcsc_catalog"] = report;
    }
    if let Some(model_3d) = model_3d_report {
        body["model_3d"] = model_3d;
    }

    Ok(CallToolResult::text(serde_json::to_string(&body).unwrap()))
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Easyeda3dSpec {
    pub(crate) uuid: String,
    /// Target center on the PCB in KiCad 3D coordinates (mm, X right, Y up).
    pub(crate) target_center_mm: [f64; 2],
    /// Vertical elevation in mm from `SVGNODE.attrs.z` (EasyEDA 10-mil units * 0.254).
    pub(crate) z_mm: f64,
    /// Raw EasyEDA `c_rotation` angles (CCW degrees around X, Y, Z).
    pub(crate) c_rotation_deg: [f64; 3],
}

fn round4(v: f64) -> f64 {
    let r = (v * 10_000.0).round() / 10_000.0;
    if r == 0.0 { 0.0 } else { r }
}

fn parse_triple(s: Option<&str>) -> [f64; 3] {
    let Some(s) = s else {
        return [0.0; 3];
    };
    let mut vals = [0.0; 3];
    for (slot, part) in vals.iter_mut().zip(s.split(',')) {
        if let Ok(v) = part.trim().parse::<f64>()
            && v.is_finite()
        {
            *slot = v;
        }
    }
    vals
}

/// Extract the 3D model UUID and placement metadata from EasyEDA `SVGNODE` shapes.
///
/// EasyEDA stores the actual 3D model UUID and transform inside an `SVGNODE`
/// with `attrs.c_etype == "outline3D"`. (`pkg_head["uuid_3d"]` is often absent
/// or points to an internal document UUID that returns 404 from `modules.easyeda.com`.)
pub(crate) fn parse_easyeda_3d_model(
    shapes: &[serde_json::Value],
    pkg_head_x: f64,
    pkg_head_y: f64,
) -> Option<Easyeda3dSpec> {
    for shape_val in shapes {
        let Some(s) = shape_val.as_str() else {
            continue;
        };
        let Some(json_str) = s.strip_prefix("SVGNODE~") else {
            continue;
        };
        let Ok(node) = serde_json::from_str::<serde_json::Value>(json_str) else {
            continue;
        };
        let attrs = &node["attrs"];
        if attrs["c_etype"].as_str() != Some("outline3D") {
            continue;
        }
        let Some(uuid) = attrs["uuid"]
            .as_str()
            .map(str::trim)
            .filter(|u| !u.is_empty())
        else {
            continue;
        };

        let c_rotation_deg = parse_triple(attrs["c_rotation"].as_str());
        let z_raw: f64 = attrs["z"]
            .as_str()
            .and_then(|v| v.trim().parse().ok())
            .or_else(|| attrs["z"].as_f64())
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let z_mm = z_raw * 0.254;

        // Prefer the 2D outline polygon center from childNodes: some EasyEDA
        // parts carry stale canvas coordinates in `c_origin` while their
        // `childNodes` outline sits directly over the footprint pads.
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        if let Some(children) = node["childNodes"].as_array() {
            for child in children {
                let Some(pts) = child["attrs"]["points"].as_str() else {
                    continue;
                };
                let nums: Vec<f64> = pts
                    .split_whitespace()
                    .filter_map(|t| t.parse::<f64>().ok())
                    .filter(|v| v.is_finite())
                    .collect();
                for pair in nums.as_chunks::<2>().0 {
                    min_x = min_x.min(pair[0]);
                    max_x = max_x.max(pair[0]);
                    min_y = min_y.min(pair[1]);
                    max_y = max_y.max(pair[1]);
                }
            }
        }

        let target_center_mm =
            if min_x.is_finite() && max_x.is_finite() && min_y.is_finite() && max_y.is_finite() {
                let cx = ((min_x + max_x) / 2.0 - pkg_head_x) * 0.254;
                let cy = -((min_y + max_y) / 2.0 - pkg_head_y) * 0.254;
                [cx, cy]
            } else if let Some(origin) = attrs["c_origin"].as_str() {
                let mut parts = origin
                    .split(',')
                    .filter_map(|p| p.trim().parse::<f64>().ok());
                match (parts.next(), parts.next()) {
                    (Some(ox), Some(oy)) if ox.is_finite() && oy.is_finite() => {
                        [(ox - pkg_head_x) * 0.254, -(oy - pkg_head_y) * 0.254]
                    }
                    _ => [0.0, 0.0],
                }
            } else {
                [0.0, 0.0]
            };

        return Some(Easyeda3dSpec {
            uuid: uuid.to_string(),
            target_center_mm,
            z_mm,
            c_rotation_deg,
        });
    }
    None
}

fn rotate_point_xyz(mut p: [f64; 3], rot_deg: [f64; 3]) -> [f64; 3] {
    let (rx, ry, rz) = (
        rot_deg[0].to_radians(),
        rot_deg[1].to_radians(),
        rot_deg[2].to_radians(),
    );
    if rx != 0.0 {
        let (s, c) = rx.sin_cos();
        let y = p[1] * c - p[2] * s;
        let z = p[1] * s + p[2] * c;
        p[1] = y;
        p[2] = z;
    }
    if ry != 0.0 {
        let (s, c) = ry.sin_cos();
        let x = p[0] * c + p[2] * s;
        let z = -p[0] * s + p[2] * c;
        p[0] = x;
        p[2] = z;
    }
    if rz != 0.0 {
        let (s, c) = rz.sin_cos();
        let x = p[0] * c - p[1] * s;
        let y = p[0] * s + p[1] * c;
        p[0] = x;
        p[1] = y;
    }
    p
}

pub(crate) fn obj_bounds_rotated(
    obj: &str,
    c_rotation_deg: [f64; 3],
) -> Option<([f64; 3], [f64; 3])> {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut count = 0usize;
    for line in obj.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("v ") else {
            continue;
        };
        let mut coords = rest.split_whitespace();
        let x = coords.next()?.parse::<f64>().ok()?;
        let y = coords.next()?.parse::<f64>().ok()?;
        let z = coords.next()?.parse::<f64>().ok()?;
        if ![x, y, z].iter().all(|v| v.is_finite()) {
            return None;
        }
        let r = rotate_point_xyz([x, y, z], c_rotation_deg);
        for i in 0..3 {
            min[i] = min[i].min(r[i]);
            max[i] = max[i].max(r[i]);
        }
        count += 1;
    }
    (count > 0 && min.iter().chain(max.iter()).all(|v| v.is_finite())).then_some((min, max))
}

/// Compute KiCad `(offset (xyz ...))` in mm and `(rotate (xyz ...))` in degrees.
///
/// KiCad's footprint `(rotate (xyz ...))` negates right-hand axis angles relative
/// to EasyEDA's CCW `c_rotation`, and applies `(rotate ...)` before `(offset ...)`.
pub(crate) fn compute_kicad_3d_transform(
    spec: &Easyeda3dSpec,
    obj_text: Option<&str>,
) -> Option<([f64; 3], [f64; 3])> {
    let kicad_rot = [
        round4((-spec.c_rotation_deg[0]).rem_euclid(360.0)),
        round4((-spec.c_rotation_deg[1]).rem_euclid(360.0)),
        round4((-spec.c_rotation_deg[2]).rem_euclid(360.0)),
    ];
    let (min, max) = obj_text.and_then(|txt| obj_bounds_rotated(txt, spec.c_rotation_deg))?;
    let offset = {
        let model_cx = (min[0] + max[0]) / 2.0;
        let model_cy = (min[1] + max[1]) / 2.0;
        [
            round4(spec.target_center_mm[0] - model_cx),
            round4(spec.target_center_mm[1] - model_cy),
            round4(-min[2] + spec.z_mm),
        ]
    };
    Some((offset, kicad_rot))
}

pub(crate) fn is_step_bytes(bytes: &[u8]) -> bool {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |i| i + 1);
    let bytes = &bytes[start..end];
    bytes.starts_with(b"ISO-10303-21;")
        && bytes.ends_with(b"END-ISO-10303-21;")
        && bytes.windows(7).any(|w| w == b"HEADER;")
        && bytes.windows(5).any(|w| w == b"DATA;")
        && bytes.windows(7).filter(|w| *w == b"ENDSEC;").count() >= 2
}

#[derive(Default, Clone)]
struct ObjMaterial {
    diffuse: [f64; 3],
    specular: [f64; 3],
    transparency: f64,
}

/// Convert an EasyEDA Wavefront OBJ mesh into KiCad-compatible VRML 2.0 (`.wrl`).
///
/// KiCad's VRML unit is 0.1 inch (2.54 mm), so the root `Transform` applies
/// `scale 0.3937007874` (1 / 2.54) to keep vertex coordinates in millimetres.
pub(crate) fn obj_to_vrml(obj: &str) -> Option<String> {
    let mut vertices: Vec<[f64; 3]> = Vec::new();
    let mut materials: BTreeMap<String, ObjMaterial> = BTreeMap::new();
    let mut current_def_mat: Option<String> = None;
    let mut current_use_mat = String::from("default");
    let mut faces_by_mat: BTreeMap<String, Vec<Vec<usize>>> = BTreeMap::new();

    for raw_line in obj.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(head) = parts.next() else {
            continue;
        };
        match head {
            "v" => {
                let (Some(x), Some(y), Some(z)) = (
                    parts.next().and_then(|s| s.parse::<f64>().ok()),
                    parts.next().and_then(|s| s.parse::<f64>().ok()),
                    parts.next().and_then(|s| s.parse::<f64>().ok()),
                ) else {
                    return None;
                };
                if ![x, y, z].iter().all(|v| v.is_finite()) {
                    return None;
                }
                vertices.push([x, y, z]);
            }
            "newmtl" => {
                if let Some(name) = parts.next() {
                    current_def_mat = Some(name.to_string());
                    materials
                        .entry(name.to_string())
                        .or_insert_with(|| ObjMaterial {
                            diffuse: [0.7, 0.7, 0.7],
                            specular: [0.2, 0.2, 0.2],
                            transparency: 0.0,
                        });
                }
            }
            "Kd" => {
                if let Some(ref name) = current_def_mat
                    && let (Some(r), Some(g), Some(b)) = (
                        parts.next().and_then(|s| s.parse::<f64>().ok()),
                        parts.next().and_then(|s| s.parse::<f64>().ok()),
                        parts.next().and_then(|s| s.parse::<f64>().ok()),
                    )
                {
                    if ![r, g, b].iter().all(|v| v.is_finite()) {
                        return None;
                    }
                    if let Some(mat) = materials.get_mut(name) {
                        mat.diffuse = [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)];
                    }
                }
            }
            "Ks" => {
                if let Some(ref name) = current_def_mat
                    && let (Some(r), Some(g), Some(b)) = (
                        parts.next().and_then(|s| s.parse::<f64>().ok()),
                        parts.next().and_then(|s| s.parse::<f64>().ok()),
                        parts.next().and_then(|s| s.parse::<f64>().ok()),
                    )
                {
                    if ![r, g, b].iter().all(|v| v.is_finite()) {
                        return None;
                    }
                    if let Some(mat) = materials.get_mut(name) {
                        mat.specular = [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)];
                    }
                }
            }
            "d" => {
                if let Some(ref name) = current_def_mat
                    && let Some(alpha) = parts.next().and_then(|s| s.parse::<f64>().ok())
                {
                    if !alpha.is_finite() {
                        return None;
                    }
                    if let Some(mat) = materials.get_mut(name) {
                        mat.transparency = (1.0 - alpha).clamp(0.0, 1.0);
                    }
                }
            }
            "usemtl" => {
                if let Some(name) = parts.next() {
                    current_use_mat = name.to_string();
                }
            }
            "f" => {
                let mut face = Vec::new();
                for tok in parts {
                    let v_str = tok.split('/').next().unwrap_or("");
                    let idx = v_str.parse::<isize>().ok()?;
                    let resolved = if idx > 0 {
                        (idx - 1) as usize
                    } else if idx < 0 {
                        let abs = idx.unsigned_abs();
                        vertices.len().checked_sub(abs)?
                    } else {
                        return None;
                    };
                    if resolved >= vertices.len() {
                        return None;
                    }
                    face.push(resolved);
                }
                if face.len() < 3 {
                    return None;
                }
                if face.len() >= 3 {
                    faces_by_mat
                        .entry(current_use_mat.clone())
                        .or_default()
                        .push(face);
                }
            }
            _ => {}
        }
    }

    if vertices.is_empty() || faces_by_mat.is_empty() {
        return None;
    }

    let mut out = String::from(
        "#VRML V2.0 utf8\nTransform {\n  scale 0.3937007874 0.3937007874 0.3937007874\n  children [\n",
    );
    for (mat_name, faces) in faces_by_mat {
        let mat = materials.get(&mat_name).cloned().unwrap_or(ObjMaterial {
            diffuse: [0.7, 0.7, 0.7],
            specular: [0.2, 0.2, 0.2],
            transparency: 0.0,
        });
        out.push_str(&format!(
            "    Shape {{\n      appearance Appearance {{\n        material Material {{\n          diffuseColor {:.4} {:.4} {:.4}\n          specularColor {:.4} {:.4} {:.4}\n          transparency {:.4}\n        }}\n      }}\n      geometry IndexedFaceSet {{\n        solid FALSE\n        coord Coordinate {{\n          point [\n",
            mat.diffuse[0],
            mat.diffuse[1],
            mat.diffuse[2],
            mat.specular[0],
            mat.specular[1],
            mat.specular[2],
            mat.transparency
        ));
        let mut local_map: BTreeMap<usize, usize> = BTreeMap::new();
        let mut local_verts: Vec<[f64; 3]> = Vec::new();
        let mut coord_indices: Vec<String> = Vec::with_capacity(faces.len());
        for face in faces {
            let mut face_str = String::new();
            for global_idx in face {
                let local_idx = *local_map.entry(global_idx).or_insert_with(|| {
                    let next = local_verts.len();
                    local_verts.push(vertices[global_idx]);
                    next
                });
                face_str.push_str(&format!("{local_idx},"));
            }
            face_str.push_str("-1");
            coord_indices.push(face_str);
        }
        for v in local_verts {
            out.push_str(&format!("            {} {} {},\n", v[0], v[1], v[2]));
        }
        out.push_str("          ]\n        }\n        coordIndex [\n");
        for idx_line in coord_indices {
            out.push_str(&format!("          {idx_line},\n"));
        }
        out.push_str("        ]\n      }\n    }\n");
    }
    out.push_str("  ]\n}\n");
    Some(out)
}

fn body_of(result: &CallToolResult) -> serde_json::Value {
    result
        .content
        .iter()
        .find_map(|content| match content {
            ToolContent::Text { text } => serde_json::from_str(text).ok(),
            _ => None,
        })
        .unwrap_or_else(|| json!({"message": "Import step failed"}))
}

fn with_model_failure(
    result: CallToolResult,
    uuid: &str,
    path: Option<&std::path::Path>,
    stage: &str,
) -> CallToolResult {
    let mut body = body_of(&result);
    let uncertain = body["error"]["kind"] == "mutation_outcome_uncertain";
    body["model_3d"] = json!({
        "status": if uncertain { "uncertain" } else { "error" },
        "uuid": uuid,
        "path": path.map(|p| p.display().to_string()),
        "stage": stage,
        "asset_state": match stage { "attach" => "published", "download" | "prepare" => "not_written", _ => "unknown" },
        "retry_safe": false,
        "recovery": "Inspect the reported model and footprint before retrying. Imported library files are not rolled back; do not repeat the whole import blindly."
    });
    let mut result = CallToolResult::json(&body);
    result.is_error = true;
    result
}

fn model_error(
    message: impl Into<String>,
    uuid: &str,
    path: Option<&std::path::Path>,
    stage: &str,
) -> CallToolResult {
    with_model_failure(
        crate::tools::handler_error_result(message),
        uuid,
        path,
        stage,
    )
}

fn graphics_write_error(error: anyhow::Error) -> CallToolResult {
    const OPERATION: &str = "import_jlcpcb_part";
    if let Some(path) = super::readback_mismatch_path(&error) {
        return super::readback_mismatch_result(path, OPERATION);
    }
    if let Some(refusal) = error
        .chain()
        .find_map(|cause| super::non_regular_write_refusal(cause, OPERATION))
    {
        return refusal;
    }
    crate::tools::handler_error_result(error.to_string())
}

fn import_partial_failure(
    mut body: serde_json::Value,
    symbol_path: &std::path::Path,
    footprint_path: Option<&std::path::Path>,
    body_outline: Option<&serde_json::Value>,
) -> CallToolResult {
    body["success"] = json!(false);
    if let Some(report) = body_outline {
        body["footprint_body_outline"] = report.clone();
    }
    body["imported"] = json!({
        "symbol_path": symbol_path.display().to_string(),
        "footprint_path": footprint_path.map(|path| path.display().to_string()),
        "rollback_attempted": false,
        "placement": "not_attempted"
    });
    let mut result = CallToolResult::json(&body);
    result.is_error = true;
    result
}

// Both production and tests run this orchestration. Only the external download
// and footprint-writer boundaries are injectable; selection/publication are real.
async fn attach_easyeda_3d_model_with<F, FFut, A, AFut>(
    pkg_shapes: &[serde_json::Value],
    pkg_head: [f64; 2],
    project_dir: &std::path::Path,
    footprint_name: &str,
    fp_path: &std::path::Path,
    fetch: F,
    attach: A,
) -> Result<serde_json::Value, CallToolResult>
where
    F: FnOnce(String) -> FFut,
    FFut: std::future::Future<Output = anyhow::Result<crate::sourcing::easyeda::Easyeda3dAssets>>,
    A: FnOnce(serde_json::Value) -> AFut,
    AFut: std::future::Future<Output = anyhow::Result<CallToolResult>>,
{
    let Some(spec) = parse_easyeda_3d_model(pkg_shapes, pkg_head[0], pkg_head[1]) else {
        return Ok(
            json!({"status": "not_available", "reason": "no EasyEDA outline3D SVGNODE with a 3D model UUID was found for this footprint"}),
        );
    };
    let assets = fetch(spec.uuid.clone()).await.map_err(|e| {
        model_error(
            format!("Failed to download EasyEDA 3D model: {e}"),
            &spec.uuid,
            None,
            "download",
        )
    })?;
    let obj_text = assets.obj.as_deref().ok();
    // The OBJ bounds establish the EasyEDA normalization for both formats.
    // A STEP download alone does not prove its native origin or placement.
    let (offset_mm, rotation_deg) =
        compute_kicad_3d_transform(&spec, obj_text).ok_or_else(|| {
            model_error(
                format!(
                    "Cannot establish model placement without valid OBJ bounds: {}",
                    assets
                        .obj
                        .as_ref()
                        .err()
                        .map(String::as_str)
                        .unwrap_or("invalid or empty vertices")
                ),
                &spec.uuid,
                None,
                "prepare",
            )
        })?;
    let (ext, bytes) = match &assets.step {
        Ok(bytes) if is_step_bytes(bytes) => ("step", bytes.clone()),
        _ => (
            "wrl",
            obj_text
                .and_then(obj_to_vrml)
                .ok_or_else(|| {
                    model_error(
                        "No complete STEP or convertible OBJ mesh was returned",
                        &spec.uuid,
                        None,
                        "prepare",
                    )
                })?
                .into_bytes(),
        ),
    };
    let digest = crate::hex::encode_hex(&Sha256::digest(&bytes));
    let filename = format!("{footprint_name}-{}.{ext}", &digest[..16]);
    let models_dir = project_dir.join("3dmodels");
    std::fs::create_dir_all(&models_dir).map_err(|e| {
        model_error(
            format!("Failed to create 3dmodels directory: {e}"),
            &spec.uuid,
            None,
            "publish",
        )
    })?;
    let model_path = models_dir.join(&filename);
    publish_model(&model_path, &bytes)
        .map_err(|e| with_model_failure(e, &spec.uuid, Some(&model_path), "publish"))?;
    let kicad_model_path = format!("${{KIPRJMOD}}/3dmodels/{filename}");
    let args = json!({
        "footprint_path": fp_path.display().to_string(), "mode": "replace",
        "models": [{"path": kicad_model_path,
            "offset": {"x": offset_mm[0], "y": offset_mm[1], "z": offset_mm[2]},
            "rotate": {"x": rotation_deg[0], "y": rotation_deg[1], "z": rotation_deg[2]}}]
    });
    let attached = match attach(args).await {
        Ok(result) => result,
        Err(error) => {
            let result = if let Some(path) = crate::tools::readback_mismatch_path(&error) {
                crate::tools::readback_mismatch_result(path, "Attach imported 3D model")
            } else if let Some(path) = crate::tools::revision_conflict_path(&error) {
                crate::tools::revision_conflict_result(path, "Attach imported 3D model")
            } else {
                // An unclassified error from a writer does not prove no write.
                crate::tools::file_outcome_uncertain(
                    fp_path,
                    "Attach imported 3D model",
                    error.to_string(),
                )
            };
            return Err(with_model_failure(
                result,
                &spec.uuid,
                Some(&model_path),
                "attach",
            ));
        }
    };
    if attached.is_error {
        return Err(with_model_failure(
            attached,
            &spec.uuid,
            Some(&model_path),
            "attach",
        ));
    }
    Ok(
        json!({"status": "attached", "uuid": spec.uuid, "format": ext,
        "kicad_path": kicad_model_path, "path": model_path.display().to_string(),
        "offset_mm": {"x": offset_mm[0], "y": offset_mm[1], "z": offset_mm[2]},
        "rotation_degrees": {"x": rotation_deg[0], "y": rotation_deg[1], "z": rotation_deg[2]}}),
    )
}

// STEP Part-21 payloads may contain non-UTF-8 strings. Keep their original
// bytes; the S-expression writer's text-only create helper cannot publish them.
fn publish_model(path: &std::path::Path, bytes: &[u8]) -> Result<(), CallToolResult> {
    use std::io::Write;
    let conflict = || crate::tools::revision_conflict_result(path, "Publish imported 3D model");
    let io_error = |e: std::io::Error| crate::tools::handler_error_result(e.to_string());
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_file() && std::fs::read(path).ok().as_deref() == Some(bytes)
            {
                return Ok(());
            }
            return Err(conflict());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(e)),
    }
    let parent = copperpour_sexp::writer::parent_directory(path);
    let mut builder = tempfile::Builder::new();
    builder.prefix(".copperpour-model-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut staged = builder.tempfile_in(parent).map_err(io_error)?;
    staged.write_all(bytes).map_err(io_error)?;
    staged.as_file().sync_all().map_err(io_error)?;
    staged.persist_noclobber(path).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            conflict()
        } else {
            io_error(e.error)
        }
    })?;
    // The file has been published: every failed or mismatching readback is
    // uncertain, never a pre-write refusal. Do not delete it to retry.
    if std::fs::read(path).ok().as_deref() != Some(bytes) {
        return Err(crate::tools::readback_mismatch_result(
            path,
            "Publish imported 3D model",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::sourcing::easyeda::easyeda_cache_dir;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    /// A context whose catalog path names a missing file in the test thread's
    /// own directory, so a catalog lookup never touches the user's default
    /// `~/.copperpour` catalog.
    pub(super) fn test_ctx() -> ToolContext {
        ToolContext::<crate::tools::Standalone>::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: easyeda_cache_dir().map(|dir| dir.join("jlcpcb.db")),
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::empty()),
        )
    }

    #[test]
    fn sanitize_name_removes_invalid_characters() {
        assert_eq!(sanitize_name("FPC/SMD:40P"), "FPC_SMD_40P");
        assert_eq!(sanitize_name("Part \"Special\"*1"), "Part__Special__1");
        assert_eq!(sanitize_name(""), "Part");
    }

    #[test]
    fn parse_easyeda_symbol_pins_converts_coordinates_and_snaps_to_grid() {
        let shapes = vec![
            json!(
                "P~show~0~1~380~95~180~gge41~0^^380~95^^M380,95h10~#880000^^1~393.7~99~0~PIN1~start^^1~389.5~94~0~1~end"
            ),
            json!(
                "P~show~1~2~380~105~0~gge42~0^^380~105^^M380,105h10~#880000^^1~393.7~109~0~IN~start^^1~389.5~104~0~2~end"
            ),
        ];

        let head_x = 400.0;
        let head_y = 290.0;
        let pins = parse_easyeda_symbol_pins(&shapes, head_x, head_y);

        assert_eq!(pins.len(), 2);
        // Pin 1: type 0 -> passive, rot 180 -> KiCad angle 0.0 (points East into body), name PIN1, num 1
        assert_eq!(pins[0]["number"], "1");
        assert_eq!(pins[0]["name"], "PIN1");
        assert_eq!(pins[0]["electrical_type"], "passive");
        assert_eq!(pins[0]["angle"], 0.0);
        // Pin 2: type 1 -> input, rot 0 -> KiCad angle 180.0 (points West into body), name IN, num 2
        assert_eq!(pins[1]["number"], "2");
        assert_eq!(pins[1]["name"], "IN");
        assert_eq!(pins[1]["electrical_type"], "input");
        assert_eq!(pins[1]["angle"], 180.0);

        // Coordinates must be multiples of 1.27 mm
        let x1 = pins[0]["x"].as_f64().unwrap();
        let y1 = pins[0]["y"].as_f64().unwrap();
        assert!(((x1 / 1.27).round() * 1.27 - x1).abs() < 1e-6);
        assert!(((y1 / 1.27).round() * 1.27 - y1).abs() < 1e-6);
    }

    #[test]
    fn parse_easyeda_symbol_graphics_converts_rect_and_circle() {
        let shapes = vec![
            json!("R~360~278~2~2~80~44~#880000~1~0~none~gge1~0~"),
            json!("E~365~283~1.5~1.5~#880000~1~0~#880000~gge2~0"),
            json!("E~365~283~1.5~1.5~#880000~1~0~#880000~gge3~0"), // duplicate circle
        ];
        let graphics = parse_easyeda_symbol_graphics(&shapes, 400.0, 300.0);
        assert_eq!(graphics.len(), 2);
        assert_eq!(graphics[0]["type"], "rect");
        assert_eq!(graphics[0]["start"]["x"], -10.16);
        assert_eq!(graphics[0]["start"]["y"], 5.08);
        assert_eq!(graphics[0]["end"]["x"], 10.16);
        assert_eq!(graphics[0]["end"]["y"], -5.08);
        assert_eq!(graphics[0]["fill"], "background");

        assert_eq!(graphics[1]["type"], "circle");
        assert_eq!(graphics[1]["fill"], "outline");
    }

    #[test]
    fn parse_easyeda_footprint_pads_converts_smd_and_tht() {
        let shapes = vec![
            // SMD pad
            json!(
                "PAD~RECT~3926.228~2997.5~1.1811~4.7244~1~~1~0~3925.6377 2995.1378 3926.8189 2995.1378 3926.8189 2999.8622 3925.6377 2999.8622~0"
            ),
            // THT pad
            json!("PAD~OVAL~3900.0~2900.0~5.0~5.0~11~~2~1.5~~0"),
        ];

        let pkg_head_x = 3926.228;
        let pkg_head_y = 2997.5;
        let mut coverage = Coverage::new(&shapes);
        let pads = parse_easyeda_footprint_pads(&shapes, pkg_head_x, pkg_head_y, &mut coverage);

        assert_eq!(pads.len(), 2);

        // SMD Pad at (0.0, 0.0)
        assert_eq!(pads[0]["number"], "1");
        assert_eq!(pads[0]["type"], "smd");
        assert_eq!(pads[0]["shape"], "rect");
        assert_eq!(pads[0]["x"], 0.0);
        assert_eq!(pads[0]["y"], 0.0);
        assert_eq!(pads[0]["layers"], json!(["F.Cu", "F.Paste", "F.Mask"]));

        // THT Pad
        assert_eq!(pads[1]["number"], "2");
        assert_eq!(pads[1]["type"], "thru_hole");
        assert_eq!(pads[1]["shape"], "oval");
        assert_eq!(pads[1]["layers"], json!(["*.Cu", "*.Mask"]));
        assert!(pads[1]["drill"].as_f64().unwrap() > 0.0);
    }

    /// An EasyEDA bundle for a two-pin mock part, with `link` as its
    /// datasheet.
    fn mock_bundle(link: &str) -> serde_json::Value {
        json!({
            "title": "MOCK-PART-40P",
            "description": "Mock 40-Pin Connector",
            "dataStr": {
                "head": {
                    "x": 400.0,
                    "y": 290.0,
                    "c_para": {
                        "pre": "J?",
                        "name": "MOCK-PART-40P",
                        "package": "MOCK-PKG-40P",
                        "Manufacturer": "MockMfr",
                        "Manufacturer Part": "MOCK-PART-40P",
                        "JLCPCB Part Class": "Basic Part"
                    }
                },
                "shape": [
                    "P~show~0~1~380~95~180~gge1~0^^380~95^^M380,95h10~#880000^^1~393.7~99~0~P1~start^^1~389.5~94~0~1~end",
                    "P~show~0~2~380~105~180~gge2~0^^380~105^^M380,105h10~#880000^^1~393.7~109~0~P2~start^^1~389.5~104~0~2~end"
                ]
            },
            "packageDetail": {
                "title": "MOCK-PKG-40P",
                "dataStr": {
                    "head": {
                        "x": 100.0,
                        "y": 100.0,
                        "c_para": {
                            "package": "MOCK-PKG-40P",
                            "link": link
                        }
                    },
                    "shape": [
                        "PAD~RECT~100.0~100.0~1.0~2.0~1~~1~0~100 100~0",
                        "PAD~RECT~105.0~100.0~1.0~2.0~1~~2~0~105 100~0",
                        "TRACK~1~3~~95 95 110 95~gge1~0"
                    ]
                }
            }
        })
    }

    async fn served_import_shapes(
        project: &std::path::Path,
        lcsc_id: &str,
        shapes: &[&str],
        expected_pending_kind: Option<&str>,
    ) -> CallToolResult {
        let mut bundle = mock_bundle("https://example.com/mock.pdf");
        bundle["packageDetail"]["dataStr"]["shape"]
            .as_array_mut()
            .unwrap()
            .extend(shapes.iter().map(|shape| json!(shape)));
        served_import_bundle(project, lcsc_id, bundle, expected_pending_kind).await
    }

    async fn served_import_bundle(
        project: &std::path::Path,
        lcsc_id: &str,
        bundle: serde_json::Value,
        expected_pending_kind: Option<&str>,
    ) -> CallToolResult {
        let cache_dir = easyeda_cache_dir().unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        let cache_file = cache_dir.join(format!("{lcsc_id}.json"));
        std::fs::write(&cache_file, bundle.to_string()).unwrap();

        let mut config = test_ctx().config;
        config.auto_load_toolsets = true;
        let handler = crate::test_handler(config).await.unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1155,
                "method": "tools/call",
                "params": {
                    "name": "import_jlcpcb_part",
                    "arguments": {
                        "project_dir": project,
                        "lcsc_id": lcsc_id,
                        "library_name": "test_jlc"
                    }
                }
            }))
            .await;
        let _ = std::fs::remove_file(&cache_file);

        let captured = reporter.captured();
        if let Some(kind) = expected_pending_kind {
            assert_eq!(captured.len(), 1);
            assert_eq!(captured[0].error_kind, kind);
        } else {
            assert!(captured.is_empty());
        }

        serde_json::from_value(response.unwrap().result.expect("a tool result")).unwrap()
    }

    #[tokio::test]
    async fn served_import_writes_source_footprint_graphics_on_each_layer() {
        let project = tempfile::tempdir().unwrap();
        let result = served_import_shapes(
            project.path(),
            "C9999993",
            &[
                "TRACK~1~3~~110 120 110 120 130 140~gge30~0",
                "TRACK~2~4~~110 90 130 80~gge31~0",
                "CIRCLE~140~150~5~1~12~gge32~0",
                "TRACK~1~1",
            ],
            None,
        )
        .await;
        assert!(!result.is_error, "{:?}", result.content);

        let body = body_of(&result);
        let path = body["footprint_path"].as_str().unwrap();
        let saved = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
        // KiCad 10.0.8's resave of this import (see the fixture's README).
        let kicad = copperpour_sexp::parse_sexp(include_str!(
            "../../../copperpour-core/tests/fixtures/easyeda_mapped_graphics_kicad10.kicad_mod"
        ))
        .unwrap();
        assert_eq!(footprint_geometry(&saved), footprint_geometry(&kicad));
        for tag in ["fp_rect", "fp_circle"] {
            assert!(
                saved
                    .find_all(tag)
                    .iter()
                    .all(|graphic| { graphic.find_str("layer") != Some("F.SilkS") }),
                "generated {tag} must be suppressed when source silk is present"
            );
        }
        let kicad_geometry = footprint_geometry(&kicad);
        for item in [
            r#"(fp_line (start 2.54 5.08) (end 7.62 10.16) (stroke (width 0.254) (type solid)) (layer F.SilkS))"#,
            r#"(fp_line (start 2.54 -2.54) (end 7.62 -5.08) (stroke (width 0.508) (type solid)) (layer B.SilkS))"#,
            r#"(fp_circle (center 10.16 12.7) (end 11.43 12.7) (stroke (width 0.254) (type solid)) (fill none) (layer F.Fab))"#,
        ] {
            assert!(kicad_geometry.iter().any(|seen| seen == item), "{item}");
        }
        assert_eq!(
            kicad_geometry
                .iter()
                .filter(|item| item.starts_with("(pad "))
                .count(),
            2
        );
        assert!(
            kicad_geometry
                .iter()
                .any(|item| item.starts_with("(fp_rect ") && item.ends_with("(layer F.CrtYd))"))
        );
    }

    /// The footprint's graphics and pads, without UUIDs, in a fixed order,
    /// with KiCad's `(fill no)` spelled as Copperpour writes it.
    fn footprint_geometry(footprint: &copperpour_sexp::SexpNode) -> Vec<String> {
        fn render(node: &copperpour_sexp::SexpNode) -> Option<String> {
            if let Some(text) = node.as_str() {
                return Some(text.to_string());
            }
            if node.head() == Some("uuid") {
                return None;
            }
            if node.head() == Some("fill") && node.get(1).and_then(|v| v.as_str()) == Some("no") {
                return Some("(fill none)".to_string());
            }
            let parts: Vec<_> = node.children()?.iter().filter_map(render).collect();
            Some(format!("({})", parts.join(" ")))
        }
        let mut items: Vec<_> = footprint
            .children()
            .unwrap()
            .iter()
            .filter(|item| {
                matches!(
                    item.head(),
                    Some("fp_line" | "fp_circle" | "fp_rect" | "fp_poly" | "fp_arc" | "pad")
                )
            })
            .filter_map(render)
            .collect();
        items.sort();
        items
    }

    type ImportFault = (&'static str, fn(&std::path::Path));

    thread_local! {
        static IMPORT_FAULT: std::cell::Cell<Option<ImportFault>> = const { std::cell::Cell::new(None) };
    }

    pub(super) fn apply_import_fault(stage: &str, path: &std::path::Path) {
        IMPORT_FAULT.with(|pending| {
            if let Some((_, fault)) = pending.get().filter(|(target, _)| *target == stage) {
                pending.set(None);
                fault(path);
            }
        });
    }

    #[tokio::test]
    async fn served_import_stops_at_uncertain_symbol_deletion() {
        let project = tempfile::tempdir().unwrap();
        let path = project.path();
        let library = path.join("test_jlc.kicad_sym");
        let mut other = mock_bundle("https://example.com/mock.pdf");
        other["dataStr"]["head"]["c_para"]["Manufacturer Part"] = json!("OTHER");
        assert!(
            !served_import_bundle(path, "C9999980", other, None)
                .await
                .is_error
        );
        // Add a new symbol to an existing library, then replace it normally.
        for _ in 0..2 {
            let result = served_import_shapes(path, "C9999981", &[], None).await;
            assert!(!result.is_error, "{result:?}");
            let saved = std::fs::read_to_string(&library).unwrap();
            assert!(saved.contains("OTHER"));
            assert_eq!(saved.matches("(symbol \"MOCK-PART-40P\"").count(), 1);
        }

        copperpour_sexp::writer::test_hooks::fail_directory_sync_after_replace(&library);
        let result =
            served_import_shapes(path, "C9999981", &[], Some("mutation_outcome_uncertain")).await;
        assert!(result.is_error);
        let body = body_of(&result);
        assert_eq!(body["error"]["kind"], "mutation_outcome_uncertain");
        assert_eq!(body["error"]["path"], json!(library));
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("reload and inspect")
        );
        let saved = std::fs::read_to_string(&library).unwrap();
        assert!(saved.contains("OTHER"));
        assert!(!saved.contains("MOCK-PART-40P"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn served_import_distinguishes_denial_before_and_after_deletion() {
        use std::os::unix::fs::PermissionsExt;
        let project = tempfile::tempdir().unwrap();
        let path = project.path();
        let library = path.join("test_jlc.kicad_sym");
        let import = || served_import_shapes(path, "C9999979", &[], None);
        assert!(!import().await.is_error);
        let original = std::fs::read(&library).unwrap();
        let mode = library.metadata().unwrap().permissions();
        let deny = |path: &std::path::Path| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        };
        deny(&library);
        if std::fs::File::open(&library).is_ok() {
            return; // Privileged users can still read mode 000.
        }
        let result = import().await;
        assert!(result.is_error);
        let body = body_of(&result);
        assert_eq!(body["error"]["kind"], "file_not_found");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains("exists but could not be read"));
        assert!(!message.contains("Removed symbol"));
        std::fs::set_permissions(&library, mode.clone()).unwrap();
        assert_eq!(std::fs::read(&library).unwrap(), original);

        IMPORT_FAULT.set(Some(("before_create", deny)));
        let result = import().await;
        assert!(result.is_error);
        let body = body_of(&result);
        assert_eq!(body["error"]["kind"], "file_not_found");
        assert_eq!(body["error"]["path"], json!(library));
        assert_ne!(body["success"], true);
        let message = body["message"].as_str().unwrap();
        assert!(message.contains("Removed symbol 'MOCK-PART-40P'"));
        assert!(message.contains("Inspect the library before retrying"));
        assert!(message.contains("exists but could not be read"));
        std::fs::set_permissions(&library, mode).unwrap();
        assert!(
            !std::fs::read_to_string(library)
                .unwrap()
                .contains("MOCK-PART-40P")
        );

        // The same refusal with no previous symbol must not claim a deletion.
        IMPORT_FAULT.set(Some(("before_create", deny)));
        let result = import().await;
        assert!(result.is_error);
        let body = body_of(&result);
        assert_eq!(body["error"]["kind"], "file_not_found");
        assert!(!body["message"].as_str().unwrap().contains("Removed symbol"));
    }

    #[tokio::test]
    async fn served_import_preserves_the_delete_refusal_for_a_wrong_library_root() {
        let project = tempfile::tempdir().unwrap();
        let library = project.path().join("test_jlc.kicad_sym");
        let sheet =
            include_bytes!("../../../copperpour-core/tests/fixtures/derived_lib_name.kicad_sch");
        std::fs::write(&library, sheet).unwrap();
        let result = served_import_shapes(project.path(), "C9999978", &[], None).await;
        assert!(result.is_error);
        let body = body_of(&result);
        assert_eq!(body["error"]["kind"], "malformed_file");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("nothing was deleted")
        );
        assert_eq!(std::fs::read(library).unwrap(), sheet);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn served_import_reports_symbol_when_footprint_read_is_denied() {
        use std::os::unix::fs::PermissionsExt;
        let project = tempfile::tempdir().unwrap();
        let symbol = project.path().join("test_jlc.kicad_sym");
        let footprint = project
            .path()
            .join("test_jlc.pretty/MOCK-PKG-40P.kicad_mod");
        std::fs::create_dir(footprint.parent().unwrap()).unwrap();
        std::fs::File::create(&footprint).unwrap();
        std::fs::set_permissions(&footprint, std::fs::Permissions::from_mode(0o000)).unwrap();
        match std::fs::File::open(&footprint) {
            Ok(_) => return, // Privileged users can still read mode 000.
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied),
        }
        let result = served_import_shapes(project.path(), "C9999982", &[], None).await;
        assert!(result.is_error);
        let body = body_of(&result);
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert_eq!(body["error"]["path"], json!(footprint));
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("Inspect the symbol before retrying")
        );
        assert_eq!(body["imported"]["symbol_path"], json!(symbol));
        assert_eq!(body["imported"]["footprint_path"], json!(null));
        assert_eq!(body["imported"]["placement"], "not_attempted");
        assert!(
            std::fs::read_to_string(symbol)
                .unwrap()
                .contains("MOCK-PART-40P")
        );
        assert_eq!(footprint.metadata().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn served_import_reports_the_partial_graphics_write() {
        let project = tempfile::tempdir().unwrap();
        let initial_import = served_import_shapes(project.path(), "C9999995", &[], None).await;
        assert!(!initial_import.is_error, "{:?}", initial_import.content);
        let table_path = project.path().join("fp-lib-table");
        let table_before = std::fs::read(&table_path).unwrap();

        IMPORT_FAULT.with(|pending| {
            pending.set(Some(("F.Fab", |path| {
                use std::io::Write;
                let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
                file.write_all(b"\n   \n").unwrap();
            })));
        });
        let result = served_import_shapes(
            project.path(),
            "C9999995",
            &[
                "TRACK~2~4~~110 90 130 80~gge31~0",
                "CIRCLE~140~150~5~1~12~gge32~0",
                "TRACK~1~3~~110 120 130 140~gge30~0",
            ],
            None,
        )
        .await;
        assert!(result.is_error, "{:?}", result.content);
        let body = body_of(&result);
        assert_eq!(body["success"], false);
        assert!(body.get("footprint_coverage").is_none());
        assert_eq!(body["error"]["kind"], "conflict");
        assert!(body["message"].as_str().unwrap().contains("changed"));
        let graphics = &body["footprint_graphics"];
        assert_eq!(graphics["stage"], "write_footprint_graphics");
        assert_eq!(graphics["status"], "partial");
        assert_eq!(graphics["layer"], "F.Fab");
        assert_eq!(graphics["applied_layers"], json!(["B.SilkS"]));
        assert_eq!(graphics["unattempted_layers"], json!(["F.SilkS"]));
        assert_eq!(body["imported"]["placement"], "not_attempted");
        assert!(std::path::Path::new(body["imported"]["symbol_path"].as_str().unwrap()).is_file());
        let path = body["imported"]["footprint_path"].as_str().unwrap();
        let content = std::fs::read_to_string(path).unwrap();
        assert!(content.ends_with("\n   \n"));
        let saved = copperpour_sexp::parse_sexp(&content).unwrap();
        let lines = saved.find_all("fp_line");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].find_str("layer"), Some("B.SilkS"));
        assert!(
            saved
                .find_all("fp_circle")
                .iter()
                .all(|circle| circle.find_str("layer") != Some("F.Fab"))
        );
        assert_eq!(saved.find_all("pad").len(), 2);
        for tag in ["fp_rect", "fp_circle"] {
            assert!(
                saved
                    .find_all(tag)
                    .iter()
                    .any(|graphic| graphic.find_str("layer") == Some("F.SilkS"))
            );
        }
        assert_eq!(std::fs::read(table_path).unwrap(), table_before);
    }

    #[tokio::test]
    async fn served_import_refuses_invalid_mapped_graphics_before_writing() {
        let project = tempfile::tempdir().unwrap();
        let symbol = project.path().join("test_jlc.kicad_sym");
        std::fs::write(&symbol, "existing symbol library").unwrap();
        for (shape, diagnostic) in [
            ("CIRCLE~140~150~0~1~12~gge32~0", "F.Fab"),
            ("TRACK~-1~3~~100 100 100 100~gge1~0", "stroke_width_mm"),
            ("TRACK~1~3", "Invalid TRACK geometry on F.SilkS"),
        ] {
            let result = served_import_shapes(project.path(), "C9999996", &[shape], None).await;
            assert!(result.is_error, "{:?}", result.content);
            let body = body_of(&result);
            assert_eq!(body["error"]["kind"], "plan_blocked");
            assert!(body["message"].as_str().unwrap().contains(diagnostic));
            assert_eq!(
                std::fs::read_to_string(&symbol).unwrap(),
                "existing symbol library"
            );
            assert!(!project.path().join("test_jlc.pretty").exists());
        }
    }

    #[tokio::test]
    async fn served_import_reports_uncertain_graphics_after_replace() {
        use copperpour_sexp::writer::test_hooks::fail_directory_sync_after_replace;

        let project = tempfile::tempdir().unwrap();
        IMPORT_FAULT.with(|pending| {
            pending.set(Some(("F.Fab", fail_directory_sync_after_replace)));
        });
        let result = served_import_shapes(
            project.path(),
            "C9999994",
            &[
                "TRACK~2~4~~110 90 130 80~gge31~0",
                "CIRCLE~140~150~5~1~12~gge32~0",
                "SOLIDREGION~99~~M 95 95 L 110 95 110 105 95 105 Z~solid~gge50",
            ],
            Some("mutation_outcome_uncertain"),
        )
        .await;
        assert!(result.is_error, "{:?}", result.content);
        let body = body_of(&result);
        assert_eq!(body["success"], false);
        assert_eq!(body["error"]["kind"], "mutation_outcome_uncertain");
        let graphics = &body["footprint_graphics"];
        assert_eq!(graphics["stage"], "write_footprint_graphics");
        assert_eq!(graphics["status"], "uncertain");
        assert_eq!(body["footprint_body_outline"]["status"], "converted");
        assert_eq!(graphics["layer"], "F.Fab");
        assert_eq!(graphics["applied_layers"], json!(["B.SilkS"]));
        assert_eq!(graphics["unattempted_layers"], json!(["F.SilkS"]));
        assert!(
            graphics["recovery"]
                .as_str()
                .unwrap()
                .contains("before retrying")
        );

        let imported = &body["imported"];
        assert_eq!(imported["placement"], "not_attempted");
        assert!(std::path::Path::new(imported["symbol_path"].as_str().unwrap()).is_file());
        assert_eq!(body["error"]["path"], imported["footprint_path"]);
        let content =
            std::fs::read_to_string(imported["footprint_path"].as_str().unwrap()).unwrap();
        let saved = copperpour_sexp::parse_sexp(&content).unwrap();
        let lines = saved.find_all("fp_line");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].find_str("layer"), Some("B.SilkS"));
        assert!(
            saved
                .find_all("fp_circle")
                .iter()
                .any(|circle| circle.find_str("layer") == Some("F.Fab"))
        );
        assert!(!project.path().join("fp-lib-table").exists());
    }

    #[tokio::test]
    async fn served_import_counts_omitted_source_records_on_mixed_layers() {
        let project = tempfile::tempdir().unwrap();
        let mut bundle = mock_bundle("https://example.com/mock.pdf");
        let pkg = &mut bundle["packageDetail"]["dataStr"];
        pkg["layers"] = json!([
            "3~TopSilkLayer~yellow",
            "4~UnusedBottomSilk",
            "87~UnmappedLayer",
            "101~ComponentPolarityLayer"
        ]);
        pkg["shape"].as_array_mut().unwrap().extend([
            json!("TRACK~1~3~~110 120 130 140 140 150~gge33~0"),
            json!("ARC~1~3~~M 100 100 A 10 10 0 0 1 120 100~~gge34"),
            json!("ARC~1~3~~M 120 100 A 10 10 0 0 1 140 100~~gge35"),
            json!("TRACK~1~87~~110 120 130 140~gge36~0"),
            json!("RECT~140~150~5~1~101~gge37~0"),
            json!("HOLE~120~130~bad~gge38~0"),
            json!("SVGNODE~{}"),
            // Malformed records the parsers detect.
            json!("TRACK~1~3~~10 10 10 10~gge39~0"),
            json!("TRACK~1~87"),
            json!("TRACK~1"),
            json!("CIRCLE~1~2"),
            json!("PAD"),
            json!("PAD~RECT~1~2"),
            json!("HOLE"),
        ]);
        let result = served_import_bundle(project.path(), "C9999986", bundle, None).await;
        assert!(!result.is_error, "{:?}", result.content);
        let body = body_of(&result);
        let coverage = &body["footprint_coverage"];
        assert_eq!(
            coverage,
            &json!({
                "omissions": [
                    {"record_type": "ARC", "source_layer_id": "3", "source_layer_name": "TopSilkLayer",
                     "count": 2, "reason": "unsupported_record", "purpose": "artwork"},
                    {"record_type": "CIRCLE", "source_layer_id": null, "source_layer_name": null,
                     "count": 1, "reason": "malformed_record", "purpose": "unknown"},
                    {"record_type": "HOLE", "source_layer_id": null, "source_layer_name": null,
                     "count": 2, "reason": "malformed_record", "purpose": "mechanical"},
                    {"record_type": "PAD", "source_layer_id": null, "source_layer_name": null,
                     "count": 2, "reason": "malformed_record", "purpose": "electrical"},
                    {"record_type": "RECT", "source_layer_id": "101", "source_layer_name": "ComponentPolarityLayer",
                     "count": 1, "reason": "unsupported_record", "purpose": "artwork"},
                    {"record_type": "TRACK", "source_layer_id": null, "source_layer_name": null,
                     "count": 1, "reason": "malformed_record", "purpose": "unknown"},
                    {"record_type": "TRACK", "source_layer_id": "3", "source_layer_name": "TopSilkLayer",
                     "count": 1, "reason": "malformed_record", "purpose": "artwork"},
                    {"record_type": "TRACK", "source_layer_id": "87", "source_layer_name": "UnmappedLayer",
                     "count": 1, "reason": "unmappable_layer", "purpose": "unknown"},
                    {"record_type": "TRACK", "source_layer_id": "87", "source_layer_name": "UnmappedLayer",
                     "count": 1, "reason": "malformed_record", "purpose": "unknown"}
                ],
                "fallbacks": [{"kind": "fabrication_body", "layer": "F.Fab", "reason": "no_source_body"}]
            })
        );
        let path = body["footprint_path"].as_str().unwrap();
        let saved = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(saved.find_all("pad").len(), 2);
        // The extra track is one source record that produced two saved segments,
        // and the zero-length track wrote none.
        assert_eq!(saved.find_all("fp_line").len(), 3);
        assert!(saved.find_all("fp_arc").is_empty());
        assert!(saved.find_all("fp_circle").is_empty());
        assert_eq!(
            saved.find_all("fp_poly")[0].find_str("layer"),
            Some("F.Fab")
        );
    }

    #[tokio::test]
    async fn served_import_reports_verified_fallbacks_without_omissions() {
        let project = tempfile::tempdir().unwrap();
        let mut bundle = mock_bundle("https://example.com/mock.pdf");
        bundle["packageDetail"]["dataStr"]["shape"]
            .as_array_mut()
            .unwrap()
            .retain(|record| record.as_str().unwrap().starts_with("PAD~"));
        let result = served_import_bundle(project.path(), "C9999987", bundle, None).await;
        assert!(!result.is_error, "{:?}", result.content);
        let body = body_of(&result);
        assert_eq!(
            body["footprint_coverage"],
            json!({
                "omissions": [],
                "fallbacks": [
                    {"kind": "silkscreen", "layer": "F.SilkS", "reason": "no_usable_source_silk"},
                    {"kind": "fabrication_body", "layer": "F.Fab", "reason": "no_source_body"}
                ]
            })
        );
        let path = body["footprint_path"].as_str().unwrap();
        let saved = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(saved.find_all("pad").len(), 2);
        assert!(
            saved
                .find_all("fp_rect")
                .iter()
                .any(|rect| rect.find_str("layer") == Some("F.SilkS"))
        );
        assert_eq!(
            saved.find_all("fp_poly")[0].find_str("layer"),
            Some("F.Fab")
        );
    }

    #[tokio::test]
    async fn served_import_uses_source_body_in_place_of_the_generated_fab_outline() {
        use copperpour_sexp::SexpNode;

        fn preserved_items(root: &SexpNode) -> Vec<Vec<&SexpNode>> {
            root.children()
                .unwrap()
                .iter()
                .filter(|item| {
                    matches!(
                        item.head(),
                        Some("pad" | "fp_rect" | "fp_circle" | "fp_line")
                    )
                })
                .map(|item| {
                    item.children()
                        .unwrap()
                        .iter()
                        .filter(|child| child.head() != Some("uuid"))
                        .collect()
                })
                .collect()
        }

        /// The body, pads, and courtyard, without UUIDs, in a fixed order:
        /// KiCad sorts graphics and pads when it saves.
        fn body_pads_and_courtyard(root: &SexpNode) -> Vec<String> {
            let mut items: Vec<_> = root
                .children()
                .unwrap()
                .iter()
                .filter(|item| match item.head() {
                    Some("fp_poly" | "pad") => true,
                    Some("fp_rect") => item.find_str("layer").is_some_and(|l| l.ends_with("CrtYd")),
                    _ => false,
                })
                .map(|item| {
                    let children: Vec<_> = item
                        .children()
                        .unwrap()
                        .iter()
                        .filter(|child| child.head() != Some("uuid"))
                        .collect();
                    format!("{children:?}")
                })
                .collect();
            items.sort();
            items
        }

        // Provenance in tests/fixtures/easyeda_body_kicad10.README.md.
        for (lcsc_id, fixture, expected_vertices, kicad) in [
            (
                "C9999989",
                include_str!("../../../copperpour-core/tests/fixtures/easyeda-c2834716-holes.json"),
                [(-11.0, 2.5), (-11.0, -2.5), (11.0, -2.5), (11.0, 2.5)],
                include_str!(
                    "../../../copperpour-core/tests/fixtures/easyeda_body_c2834716_kicad10.kicad_mod"
                ),
            ),
            (
                "C9999985",
                include_str!("../../../copperpour-core/tests/fixtures/easyeda-c6186-body.json"),
                [(-1.85, 3.25), (-1.85, -3.25), (1.65, -3.25), (1.65, 3.25)],
                include_str!(
                    "../../../copperpour-core/tests/fixtures/easyeda_body_c6186_kicad10.kicad_mod"
                ),
            ),
        ] {
            let source: serde_json::Value = serde_json::from_str(fixture).unwrap();
            let mut bundle = mock_bundle("https://example.com/mock.pdf");
            let package = &mut bundle["packageDetail"]["dataStr"];
            package["head"]["x"] = source["head"]["x"].clone();
            package["head"]["y"] = source["head"]["y"].clone();
            package["shape"] = source["shape"].clone();

            let mut baseline_bundle = bundle.clone();
            baseline_bundle["packageDetail"]["dataStr"]["shape"]
                .as_array_mut()
                .unwrap()
                .retain(|record| !record.as_str().unwrap().starts_with("SOLIDREGION~99~"));
            let baseline_dir = tempfile::tempdir().unwrap();
            let baseline =
                served_import_bundle(baseline_dir.path(), lcsc_id, baseline_bundle, None).await;
            assert!(!baseline.is_error, "{:?}", baseline.content);
            let baseline_body = body_of(&baseline);
            assert!(baseline_body.get("footprint_body_outline").is_none());
            assert!(
                baseline_body["footprint_coverage"]["fallbacks"]
                    .as_array()
                    .unwrap()
                    .contains(&json!({"kind": "fabrication_body", "layer": "F.Fab", "reason": "no_source_body"})),
                "{lcsc_id}"
            );
            let baseline_path = baseline_body["footprint_path"].as_str().unwrap();
            let baseline_saved =
                copperpour_sexp::parse_sexp(&std::fs::read_to_string(baseline_path).unwrap())
                    .unwrap();
            let generated = baseline_saved.find_all("fp_poly");
            assert!(baseline_saved.find("fp_text").is_none());
            assert_eq!(generated.len(), 1);
            assert_eq!(generated[0].find_str("layer"), Some("F.Fab"));
            assert_eq!(generated[0].find("pts").unwrap().find_all("xy").len(), 5);

            let project = tempfile::tempdir().unwrap();
            let result = served_import_bundle(project.path(), lcsc_id, bundle, None).await;
            assert!(!result.is_error, "{:?}", result.content);
            let body = body_of(&result);
            assert_eq!(body["footprint_body_outline"]["status"], "converted");
            assert_eq!(body["footprint_body_outline"]["layer"], "F.Fab");
            // The written body is neither an omission nor a fallback.
            let coverage = &body["footprint_coverage"];
            assert!(
                !coverage["omissions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|omission| omission["record_type"] == "SOLIDREGION"
                        && omission["source_layer_id"] == "99"),
                "{lcsc_id}: {coverage}"
            );
            assert!(
                !coverage["fallbacks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|fallback| fallback["kind"] == "fabrication_body"),
                "{lcsc_id}: {coverage}"
            );

            let path = body["footprint_path"].as_str().unwrap();
            let saved =
                copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
            let polygons = saved.find_all("fp_poly");
            assert!(saved.find("fp_text").is_none());
            assert_eq!(polygons.len(), 1, "{lcsc_id}");
            let outline = polygons[0];
            assert_eq!(outline.find_str("layer"), Some("F.Fab"));
            assert_eq!(outline.find_str("fill"), Some("no"));
            let vertices: Vec<_> = outline
                .find("pts")
                .unwrap()
                .find_all("xy")
                .into_iter()
                .map(|point| (point.get_f64(1).unwrap(), point.get_f64(2).unwrap()))
                .collect();
            // The rectangle keeps three source corners; pin 1 gets a chamfer.
            assert_eq!(vertices.len(), 5, "{lcsc_id}");
            let kept = expected_vertices
                .iter()
                .filter(|corner| vertices.contains(corner))
                .count();
            assert_eq!(kept, 3, "{lcsc_id}");
            let span = |pick: fn(&(f64, f64)) -> f64| {
                let values = vertices.iter().map(pick);
                (
                    values.clone().fold(f64::INFINITY, f64::min),
                    values.fold(f64::NEG_INFINITY, f64::max),
                )
            };
            let expected_span = |pick: fn(&(f64, f64)) -> f64| {
                let values = expected_vertices.iter().map(pick);
                (
                    values.clone().fold(f64::INFINITY, f64::min),
                    values.fold(f64::NEG_INFINITY, f64::max),
                )
            };
            assert_eq!(span(|p| p.0), expected_span(|p| p.0), "{lcsc_id}");
            assert_eq!(span(|p| p.1), expected_span(|p| p.1), "{lcsc_id}");
            assert_eq!(
                preserved_items(&saved),
                preserved_items(&baseline_saved),
                "{lcsc_id}"
            );
            // The source body is not the pad-derived outline it replaces.
            assert_ne!(generated[0].find("pts"), outline.find("pts"), "{lcsc_id}");
            // KiCad's resave keeps the body, pads, and courtyard as written.
            let kicad = copperpour_sexp::parse_sexp(kicad).unwrap();
            assert_eq!(
                body_pads_and_courtyard(&saved),
                body_pads_and_courtyard(&kicad),
                "{lcsc_id}"
            );
        }
    }

    #[tokio::test]
    async fn served_import_keeps_generated_back_fab_outline_for_back_only_pads() {
        let project = tempfile::tempdir().unwrap();
        let mut bundle = mock_bundle("https://example.com/mock.pdf");
        let shapes = bundle["packageDetail"]["dataStr"]["shape"]
            .as_array_mut()
            .unwrap();
        for shape in shapes.iter_mut() {
            let record = shape.as_str().unwrap();
            if record.starts_with("PAD~") {
                *shape = json!(record.replacen("~1~~", "~2~~", 1));
            }
        }
        shapes.push(json!(
            "SOLIDREGION~99~~M 95 95 L 110 95 110 105 95 105 Z~solid~gge50"
        ));
        let result = served_import_bundle(project.path(), "C9999984", bundle, None).await;
        assert!(!result.is_error, "{:?}", result.content);
        let body = body_of(&result);
        assert_eq!(body["footprint_body_outline"]["status"], "unsupported");
        assert!(
            body["footprint_body_outline"]["reason"]
                .as_str()
                .unwrap()
                .contains("back")
        );
        // The unwritten body is an omission, and the generated outline and
        // silk on the back are the fallbacks.
        assert_eq!(
            body["footprint_coverage"],
            json!({
                "omissions": [
                    {"record_type": "SOLIDREGION", "source_layer_id": "99", "source_layer_name": null,
                     "count": 1, "reason": "unsupported_geometry", "purpose": "artwork"}
                ],
                "fallbacks": [
                    {"kind": "silkscreen", "layer": "B.SilkS", "reason": "no_usable_source_silk"},
                    {"kind": "fabrication_body", "layer": "B.Fab", "reason": "unsupported_source_body"}
                ]
            })
        );

        let path = body["footprint_path"].as_str().unwrap();
        let saved = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(
            saved
                .find_all("pad")
                .iter()
                .all(|pad| pad.find_str("layers") == Some("B.Cu"))
        );
        // The generated silk rectangle is still saved on the back.
        assert!(
            saved
                .find_all("fp_rect")
                .iter()
                .any(|rect| rect.find_str("layer") == Some("B.SilkS"))
        );
        // The generated pad-based outline stays; no front body is added.
        let polygons = saved.find_all("fp_poly");
        assert_eq!(polygons.len(), 1);
        assert_eq!(polygons[0].find_str("layer"), Some("B.Fab"));
        assert_eq!(polygons[0].find("pts").unwrap().find_all("xy").len(), 5);
        // The pad envelope spans 1.524 mm in x; the 3.81 mm source body is unused.
        let xs: Vec<_> = polygons[0]
            .find("pts")
            .unwrap()
            .find_all("xy")
            .into_iter()
            .map(|point| point.get_f64(1).unwrap())
            .collect();
        let width = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max)
            - xs.iter().copied().fold(f64::INFINITY, f64::min);
        assert!(width < 2.0, "{xs:?}");
    }

    #[tokio::test]
    async fn served_import_preserves_lead_artwork_and_markings_on_user_layers() {
        use copperpour_sexp::SexpNode;

        fn existing_geometry(footprint: &SexpNode) -> Vec<Vec<&SexpNode>> {
            footprint
                .children()
                .unwrap()
                .iter()
                .filter(|item| {
                    matches!(
                        item.head(),
                        Some("pad" | "fp_rect" | "fp_circle" | "fp_line" | "fp_poly" | "zone")
                    ) && !matches!(item.find_str("layer"), Some("User.4" | "User.5"))
                })
                .map(|item| {
                    item.children()
                        .unwrap()
                        .iter()
                        .filter(|child| child.head() != Some("uuid"))
                        .collect()
                })
                .collect()
        }

        /// The artwork on User.4 and User.5 without UUIDs, in a fixed order.
        /// KiCad writes a solid fill as `yes` and no fill as `no`.
        fn user_artwork(footprint: &SexpNode) -> Vec<String> {
            let mut items: Vec<_> = footprint
                .children()
                .unwrap()
                .iter()
                .filter(|item| matches!(item.find_str("layer"), Some("User.4" | "User.5")))
                .map(|item| {
                    let xy = |node: &SexpNode| (node.get_f64(1).unwrap(), node.get_f64(2).unwrap());
                    let geometry: Vec<_> = match item.head() {
                        Some("fp_poly") => item
                            .find("pts")
                            .unwrap()
                            .find_all("xy")
                            .into_iter()
                            .map(xy)
                            .collect(),
                        Some("fp_circle") => vec![
                            xy(item.find("center").unwrap()),
                            xy(item.find("end").unwrap()),
                        ],
                        other => panic!("unexpected {other:?} on a user layer"),
                    };
                    let filled = match item.find_str("fill") {
                        Some("solid" | "yes") => true,
                        Some("none" | "no") => false,
                        other => panic!("unexpected fill {other:?}"),
                    };
                    format!(
                        "{:?} {geometry:?} stroke {:?} filled {filled} {:?}",
                        item.head(),
                        item.find("stroke").unwrap().find_f64("width"),
                        item.find_str("layer"),
                    )
                })
                .collect();
            items.sort();
            items
        }

        let artwork: serde_json::Value = serde_json::from_str(include_str!(
            "../../../copperpour-core/tests/fixtures/easyeda-lead-marking-artwork.json"
        ))
        .unwrap();
        // The fixtures are keyed by the source part. Each import is cached
        // under a mock ID, as the bundles go to the shared EasyEDA cache.
        // Provenance in tests/fixtures/easyeda_artwork_kicad10.README.md.
        for (
            lcsc_id,
            cache_id,
            fixture,
            lead_count,
            first_lead,
            mark_center,
            cutout_count,
            kicad,
        ) in [
            (
                "C2834716",
                "C9999984",
                include_str!("../../../copperpour-core/tests/fixtures/easyeda-c2834716-holes.json"),
                20,
                [
                    (-9.249, -4.0),
                    (-8.749, -4.0),
                    (-8.749, -2.3),
                    (-9.249, -2.3),
                ],
                (11.0, 4.0),
                0,
                include_str!(
                    "../../../copperpour-core/tests/fixtures/easyeda_artwork_c2834716_kicad10.kicad_mod"
                ),
            ),
            (
                "C6186",
                "C9999983",
                include_str!("../../../copperpour-core/tests/fixtures/easyeda-c6186-body.json"),
                4,
                [(2.65, -1.925), (2.65, -2.675), (3.4, -2.675), (3.4, -1.925)],
                (3.4, 3.25),
                4,
                include_str!(
                    "../../../copperpour-core/tests/fixtures/easyeda_artwork_c6186_kicad10.kicad_mod"
                ),
            ),
        ] {
            let source: serde_json::Value = serde_json::from_str(fixture).unwrap();
            let mut bundle = mock_bundle("https://example.com/mock.pdf");
            let package = &mut bundle["packageDetail"]["dataStr"];
            package["head"]["x"] = source["head"]["x"].clone();
            package["head"]["y"] = source["head"]["y"].clone();
            package["shape"] = source["shape"].clone();
            package["layers"] = artwork[lcsc_id]["layers"].clone();
            let extra = artwork[lcsc_id]["shape"].as_array().unwrap();
            package["shape"]
                .as_array_mut()
                .unwrap()
                .extend(extra.iter().cloned());

            let mut baseline_bundle = bundle.clone();
            baseline_bundle["packageDetail"]["dataStr"]["shape"]
                .as_array_mut()
                .unwrap()
                .retain(|record| {
                    let fields: Vec<_> = record.as_str().unwrap().split('~').collect();
                    !matches!(
                        fields.as_slice(),
                        ["SOLIDREGION", "100", ..] | ["CIRCLE", _, _, _, _, "101", ..]
                    )
                });
            let baseline_dir = tempfile::tempdir().unwrap();
            let baseline =
                served_import_bundle(baseline_dir.path(), cache_id, baseline_bundle, None).await;
            assert!(!baseline.is_error, "{:?}", baseline.content);
            let baseline_body = body_of(&baseline);
            let baseline_path = baseline_body["footprint_path"].as_str().unwrap();
            let baseline_saved =
                copperpour_sexp::parse_sexp(&std::fs::read_to_string(baseline_path).unwrap())
                    .unwrap();

            let project = tempfile::tempdir().unwrap();
            let result = served_import_bundle(project.path(), cache_id, bundle, None).await;
            assert!(!result.is_error, "{:?}", result.content);
            let body = body_of(&result);
            let omissions = if cutout_count == 0 {
                json!([])
            } else {
                json!([{
                    "record_type": "SOLIDREGION",
                    "source_layer_id": "100",
                    "source_layer_name": "LeadShapeLayer",
                    "count": cutout_count,
                    "reason": "unsupported_geometry",
                    "purpose": "artwork",
                }])
            };
            assert_eq!(
                body["footprint_coverage"]["omissions"], omissions,
                "{lcsc_id}"
            );

            let path = body["footprint_path"].as_str().unwrap();
            let saved =
                copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
            let leads: Vec<_> = saved
                .find_all("fp_poly")
                .into_iter()
                .filter(|poly| poly.find_str("layer") == Some("User.4"))
                .collect();
            assert_eq!(leads.len(), lead_count, "{lcsc_id}");
            assert!(
                leads
                    .iter()
                    .all(|lead| lead.find_str("fill") == Some("solid"))
            );
            let vertices: Vec<_> = leads[0]
                .find("pts")
                .unwrap()
                .find_all("xy")
                .into_iter()
                .map(|point| (point.get_f64(1).unwrap(), point.get_f64(2).unwrap()))
                .collect();
            assert_eq!(vertices, first_lead, "{lcsc_id}");

            let circles = saved.find_all("fp_circle");
            let markings: Vec<_> = circles
                .iter()
                .copied()
                .filter(|circle| circle.find_str("layer") == Some("User.5"))
                .collect();
            assert_eq!(markings.len(), 1);
            let marker = markings[0];
            let center = marker.find("center").unwrap();
            let end = marker.find("end").unwrap();
            assert_eq!(
                (center.get_f64(1), center.get_f64(2)),
                (Some(mark_center.0), Some(mark_center.1))
            );
            assert!((end.get_f64(1).unwrap() - center.get_f64(1).unwrap() - 0.03).abs() < 1e-6);
            assert_eq!(end.get_f64(2), center.get_f64(2));
            assert_eq!(marker.find("stroke").unwrap().find_f64("width"), Some(0.06));
            assert_eq!(marker.find_str("fill"), Some("none"));
            if lcsc_id == "C2834716" {
                assert!(
                    circles
                        .iter()
                        .any(|circle| circle.find_str("layer") == Some("F.SilkS"))
                );
            }
            assert_eq!(
                existing_geometry(&saved),
                existing_geometry(&baseline_saved),
                "{lcsc_id}"
            );
            // KiCad's resave keeps the artwork as written.
            let kicad = copperpour_sexp::parse_sexp(kicad).unwrap();
            let written = user_artwork(&saved);
            assert_eq!(written.len(), lead_count + 1, "{lcsc_id}");
            assert_eq!(written, user_artwork(&kicad), "{lcsc_id}");
        }
    }

    #[tokio::test]
    async fn served_import_reports_malformed_marking_and_preserves_silk_fallback() {
        let project = tempfile::tempdir().unwrap();
        let mut bundle = mock_bundle("https://example.com/mock.pdf");
        bundle["packageDetail"]["dataStr"]["shape"] = json!([
            "PAD~RECT~100~100~2~4~1~~1~0",
            "CIRCLE~140~150~0~1~101~gge32~0",
            "CIRCLE~120~150~1~1~101~gge31~0",
            // Lead regions outside the supported subset.
            "SOLIDREGION~100~~M 100 100 Q 110 110 120 100 L 110 90 Z~solid~gge33~~~~0",
            "SOLIDREGION~100~GND~M 100 100 L 110 100 110 110 100 110 Z~solid~gge34~~~~0",
            "SOLIDREGION~100~~M 100 100 L 110 100 110 110 100 110 Z~cutout~gge35~~~~0",
            "SOLIDREGION~100~~M 100 100 L 110 100",
            // Tracks on either layer and circles on the lead layer.
            "TRACK~1~101~~120 120 130 120~gge36~0",
            "TRACK~1~100~~120 120 130 120~gge37~0",
            "CIRCLE~140~150~1~1~100~gge38~0",
        ]);
        let result = served_import_bundle(project.path(), "C9999988", bundle, None).await;
        assert!(!result.is_error, "{:?}", result.content);
        let body = body_of(&result);
        assert_eq!(
            body["footprint_coverage"]["omissions"],
            json!([
                {"record_type": "CIRCLE", "source_layer_id": "100", "source_layer_name": null,
                 "count": 1, "reason": "unsupported_record", "purpose": "artwork"},
                {"record_type": "CIRCLE", "source_layer_id": "101", "source_layer_name": null,
                 "count": 1, "reason": "malformed_record", "purpose": "artwork"},
                {"record_type": "SOLIDREGION", "source_layer_id": "100", "source_layer_name": null,
                 "count": 3, "reason": "unsupported_geometry", "purpose": "artwork"},
                {"record_type": "SOLIDREGION", "source_layer_id": "100", "source_layer_name": null,
                 "count": 1, "reason": "malformed_record", "purpose": "artwork"},
                {"record_type": "TRACK", "source_layer_id": "100", "source_layer_name": null,
                 "count": 1, "reason": "unsupported_record", "purpose": "artwork"},
                {"record_type": "TRACK", "source_layer_id": "101", "source_layer_name": null,
                 "count": 1, "reason": "unsupported_record", "purpose": "artwork"}
            ])
        );
        assert_eq!(
            body["footprint_coverage"]["fallbacks"][0]["kind"],
            "silkscreen"
        );
        let saved = copperpour_sexp::parse_sexp(
            &std::fs::read_to_string(body["footprint_path"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        assert!(
            saved
                .find_all("fp_rect")
                .iter()
                .any(|rect| rect.find_str("layer") == Some("F.SilkS"))
        );
        assert_eq!(
            saved
                .find_all("fp_circle")
                .iter()
                .filter(|circle| circle.find_str("layer") == Some("User.5"))
                .count(),
            1
        );
        // No lead region was written.
        assert!(
            !saved
                .find_all("fp_poly")
                .iter()
                .any(|poly| poly.find_str("layer") == Some("User.4"))
        );
    }

    #[tokio::test]
    async fn served_import_reports_unsupported_body_and_keeps_generated_outline() {
        let project = tempfile::tempdir().unwrap();
        let result = served_import_shapes(
            project.path(),
            "C9999990",
            &["SOLIDREGION~99~~M 100 100 Q 110 110 120 100 L 110 90 Z~solid~gge50"],
            None,
        )
        .await;
        assert!(!result.is_error, "{:?}", result.content);
        let body = body_of(&result);
        assert_eq!(body["footprint_body_outline"]["status"], "unsupported");
        assert_eq!(body["footprint_body_outline"]["source_layer"], 99);
        assert_eq!(body["footprint_body_outline"]["record_count"], 1);
        assert_eq!(
            body["footprint_coverage"],
            json!({
                "omissions": [
                    {"record_type": "SOLIDREGION", "source_layer_id": "99", "source_layer_name": null,
                     "count": 1, "reason": "unsupported_geometry", "purpose": "artwork"}
                ],
                "fallbacks": [
                    {"kind": "fabrication_body", "layer": "F.Fab", "reason": "unsupported_source_body"}
                ]
            })
        );
        let path = body["footprint_path"].as_str().unwrap();
        let saved = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
        let polygons = saved.find_all("fp_poly");
        assert_eq!(polygons.len(), 1);
        assert_eq!(polygons[0].find_str("layer"), Some("F.Fab"));
        assert_eq!(polygons[0].find("pts").unwrap().find_all("xy").len(), 5);
    }

    /// Without a datasheet from EasyEDA, the import takes the catalog's, and
    /// says what the catalog gave, as every catalog tool reports it (#209).
    #[tokio::test]
    async fn import_falls_back_to_the_catalogs_datasheet_and_reports_it() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = easyeda_cache_dir().unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        let mock_lcsc_id = "C9999998";
        std::fs::write(
            cache_dir.join(format!("{mock_lcsc_id}.json")),
            serde_json::to_string(&mock_bundle("")).unwrap(),
        )
        .unwrap();
        let db_path = tmp.path().join("jlcpcb.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE components (LCSC TEXT, MFR_Part TEXT, Manufacturer TEXT, Datasheet TEXT, Description TEXT);
             INSERT INTO components VALUES ('{mock_lcsc_id}', 'MOCK-PART-40P', 'MockMfr', 'https://example.com/catalog.pdf', 'd');"
        ))
        .unwrap();
        drop(conn);

        let args = json!({
            "project_dir": tmp.path().join("project").display().to_string(),
            "lcsc_id": mock_lcsc_id,
            "library_name": "test_jlc",
            "db_path": db_path.display().to_string()
        });
        std::fs::create_dir_all(tmp.path().join("project")).unwrap();
        let result = handle_import_jlcpcb_part(&args, &test_ctx()).await.unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        let ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text response");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["datasheet_url"], "https://example.com/catalog.pdf");
        assert_eq!(body["lcsc_catalog"]["read"], true, "{body}");
        assert_eq!(body["lcsc_catalog"]["path"], json!(db_path), "{body}");
    }

    #[tokio::test]
    async fn handle_import_jlcpcb_part_with_mock_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let project_dir = tmp.path();

        // Seed mock EasyEDA response in cache
        let cache_dir = easyeda_cache_dir().unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        let mock_lcsc_id = "C9999999";
        let mut mock_bundle = mock_bundle("https://example.com/mock.pdf");
        mock_bundle["packageDetail"]["dataStr"]["shape"][1] =
            json!("PAD~RECT~105.0~100.0~1.0~2.0~2~~2~0~105 100~0");
        std::fs::write(
            cache_dir.join(format!("{mock_lcsc_id}.json")),
            serde_json::to_string(&mock_bundle).unwrap(),
        )
        .unwrap();

        let ctx = test_ctx();
        let args = json!({
            "project_dir": project_dir.display().to_string(),
            "lcsc_id": mock_lcsc_id,
            "library_name": "test_jlc"
        });

        let result = handle_import_jlcpcb_part(&args, &ctx).await.unwrap();
        assert!(!result.is_error, "{:?}", result.content);

        let ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text response");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["success"], true);
        assert_eq!(body["lcsc_id"], mock_lcsc_id);
        assert_eq!(body["mpn"], "MOCK-PART-40P");
        assert_eq!(body["manufacturer"], "MockMfr");
        assert_eq!(body["lib_id"], "test_jlc:MOCK-PART-40P");
        assert_eq!(body["footprint_id"], "test_jlc:MOCK-PKG-40P");
        assert_eq!(body["datasheet_url"], "https://example.com/mock.pdf");
        assert_eq!(body["source_attribution"], EASYEDA_ATTRIBUTION);
        // EasyEDA had a datasheet, so the catalog wasn't asked.
        assert!(body.get("lcsc_catalog").is_none(), "{body}");

        // Verify .kicad_sym was created and contains symbol with custom fields
        let sym_file = project_dir.join("test_jlc.kicad_sym");
        assert!(sym_file.is_file());
        let sym_content = std::fs::read_to_string(&sym_file).unwrap();
        assert!(sym_content.contains("MOCK-PART-40P"));
        assert!(sym_content.contains("C9999999"));
        assert!(sym_content.contains("MockMfr"));
        assert!(sym_content.contains(EASYEDA_ATTRIBUTION));

        // Verify .kicad_mod was created
        let fp_file = project_dir
            .join("test_jlc.pretty")
            .join("MOCK-PKG-40P.kicad_mod");
        assert!(fp_file.is_file());
        let fp_content = std::fs::read_to_string(&fp_file).unwrap();
        assert!(fp_content.contains(EASYEDA_ATTRIBUTION));
        assert!(fp_content.contains("(pad \"1\" smd rect"));

        assert!(fp_content.contains("(layer \"B.CrtYd\")"), "{fp_content}");
        assert!(fp_content.contains("(layer \"F.CrtYd\")"), "{fp_content}");

        // Verify library tables exist
        assert!(project_dir.join("sym-lib-table").is_file());
        assert!(project_dir.join("fp-lib-table").is_file());
    }

    /// Import the C2834716 package fixture, with `extra_shapes` appended, as
    /// `lcsc_id` into a new project. Returns the project and the result.
    async fn import_holes_fixture(
        lcsc_id: &str,
        keep_pads: bool,
        extra_shapes: &[&str],
    ) -> (tempfile::TempDir, CallToolResult) {
        let project = tempfile::tempdir().unwrap();
        let mut bundle = mock_bundle("https://example.com/mock.pdf");
        let package = holes_fixture();
        let mut shapes: Vec<_> = package["shape"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|shape| keep_pads || !shape.as_str().unwrap().starts_with("PAD~"))
            .cloned()
            .collect();
        shapes.extend(extra_shapes.iter().map(|shape| json!(shape)));
        let package_data = &mut bundle["packageDetail"]["dataStr"];
        package_data["head"]["x"] = package["head"]["x"].clone();
        package_data["head"]["y"] = package["head"]["y"].clone();
        package_data["shape"] = json!(shapes);
        let cache_dir = easyeda_cache_dir().unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        let cache_file = cache_dir.join(format!("{lcsc_id}.json"));
        std::fs::write(&cache_file, bundle.to_string()).unwrap();

        let result = handle_import_jlcpcb_part(
            &json!({
                "project_dir": project.path(),
                "lcsc_id": lcsc_id,
                "library_name": "test_jlc"
            }),
            &test_ctx(),
        )
        .await;
        let _ = std::fs::remove_file(&cache_file);
        (project, result.unwrap())
    }

    fn holes_fixture() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../../copperpour-core/tests/fixtures/easyeda-c2834716-holes.json"
        ))
        .unwrap()
    }

    fn imported_holes_footprint(project: &tempfile::TempDir) -> copperpour_sexp::SexpNode {
        let path = project
            .path()
            .join("test_jlc.pretty/MOCK-PKG-40P.kicad_mod");
        copperpour_sexp::parser::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// The distinct courtyard layers of the footprint's graphics.
    fn courtyard_layers(footprint: &copperpour_sexp::SexpNode) -> Vec<&str> {
        let mut layers: Vec<_> = footprint
            .children()
            .unwrap_or(&[])
            .iter()
            .filter_map(|item| item.find_str("layer"))
            .filter(|layer| layer.ends_with("CrtYd"))
            .collect();
        layers.sort_unstable();
        layers.dedup();
        layers
    }

    #[tokio::test]
    async fn import_writes_standalone_easyeda_holes() {
        use copperpour_sexp::schematic::parse_at;

        let (project, result) = import_holes_fixture("C9999994", true, &[]).await;
        assert!(!result.is_error, "{:?}", result.content);

        let footprint = imported_holes_footprint(&project);
        // The locating holes are mechanical: the SMD connector keeps a front
        // courtyard only, as KiCad's own SMD connectors with NPTHs do.
        assert_eq!(courtyard_layers(&footprint), ["F.CrtYd"]);
        assert!(
            footprint
                .find_all("fp_rect")
                .iter()
                .any(|rect| rect.find_str("layer") == Some("F.SilkS"))
        );
        let pads = footprint.find_all("pad");
        assert_eq!(pads.len(), 22);
        let (holes, contacts): (Vec<_>, Vec<_>) = pads
            .into_iter()
            .partition(|pad| pad.get(2).and_then(|node| node.as_str()) == Some("np_thru_hole"));
        let mut contact_numbers: Vec<_> = contacts
            .into_iter()
            .map(|pad| {
                assert_eq!(pad.get(2).and_then(|node| node.as_str()), Some("smd"));
                assert!(pad.find("drill").is_none());
                pad.get(1)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .parse::<u32>()
                    .unwrap()
            })
            .collect();
        contact_numbers.sort_unstable();
        assert_eq!(contact_numbers, (1..=20).collect::<Vec<_>>());

        let mut centers = Vec::new();
        for pad in holes {
            assert_eq!(pad.get(1).and_then(|node| node.as_str()), Some(""));
            assert_eq!(pad.get(3).and_then(|node| node.as_str()), Some("circle"));
            let (x, y, _) = parse_at(pad).unwrap();
            assert_eq!(y, 0.0);
            centers.push(x);
            assert_eq!(pad.find_f64("drill"), Some(1.2));
            let size = pad.find("size").unwrap();
            assert_eq!((size.get_f64(1), size.get_f64(2)), (Some(1.2), Some(1.2)));
        }
        centers.sort_by(f64::total_cmp);
        assert_eq!(centers, [-10.0, 10.0]);
        let fab_circles: Vec<_> = footprint
            .find_all("fp_circle")
            .into_iter()
            .filter(|circle| circle.find_str("layer") == Some("F.Fab"))
            .collect();
        assert_eq!(fab_circles.len(), 2);
        for (circle, x) in fab_circles.iter().zip([-10.0, 10.0]) {
            let center = circle.find("center").unwrap();
            assert_eq!(center.get_f64(1), Some(x));
            assert_eq!(center.get_f64(2), Some(0.0));
        }
    }

    #[tokio::test]
    async fn import_skips_unusable_easyeda_holes() {
        // A zero radius would reach the footprint writer's drill check, which
        // refuses it after the symbol is written.
        let (project, result) =
            import_holes_fixture("C9999992", true, &["HOLE~3976.385~2994.095~0~gge900~0"]).await;
        assert!(!result.is_error, "{:?}", result.content);

        let footprint = imported_holes_footprint(&project);
        let holes: Vec<_> = footprint
            .find_all("pad")
            .into_iter()
            .filter(|pad| pad.get(2).and_then(|node| node.as_str()) == Some("np_thru_hole"))
            .map(|pad| copperpour_sexp::schematic::parse_at(pad).unwrap().0)
            .collect();
        assert_eq!(holes.len(), 2, "only the two usable holes are written");
        assert!(holes.iter().all(|x| x.abs() == 10.0), "{holes:?}");
        // The skipped hole is reported, not dropped silently.
        assert_eq!(
            body_of(&result)["footprint_coverage"]["omissions"],
            json!([{"record_type": "HOLE", "source_layer_id": null, "source_layer_name": null,
                    "count": 1, "reason": "malformed_record", "purpose": "mechanical"}])
        );
    }

    #[tokio::test]
    async fn import_refuses_package_with_holes_but_no_pads() {
        let (project, result) = import_holes_fixture("C9999991", false, &[]).await;
        assert!(result.is_error);
        let ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text response");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(!project.path().join("test_jlc.kicad_sym").exists());
        assert!(!project.path().join("test_jlc.pretty").exists());
    }

    #[tokio::test]
    async fn handle_import_jlcpcb_part_reimport_replaces_existing_footprint() {
        let tmp = tempfile::tempdir().unwrap();
        let project_dir = tmp.path();

        let cache_dir = easyeda_cache_dir().unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        // Its own cache entry: tests run in parallel and the bundles differ.
        let mock_lcsc_id = "C6666666";
        let mock_bundle = mock_bundle("https://example.com/mock.pdf");
        std::fs::write(
            cache_dir.join(format!("{mock_lcsc_id}.json")),
            serde_json::to_string(&mock_bundle).unwrap(),
        )
        .unwrap();

        let ctx = test_ctx();
        let args = json!({
            "project_dir": project_dir.display().to_string(),
            "lcsc_id": mock_lcsc_id,
            "library_name": "test_jlc"
        });

        let first = handle_import_jlcpcb_part(&args, &ctx).await.unwrap();
        assert!(!first.is_error, "{:?}", first.content);

        let second = handle_import_jlcpcb_part(&args, &ctx).await.unwrap();
        assert!(
            !second.is_error,
            "re-importing an existing JLCPCB part must replace its footprint: {:?}",
            second.content
        );
    }

    #[tokio::test]
    async fn handle_import_jlcpcb_part_with_placement() {
        let tmp = tempfile::tempdir().unwrap();
        let project_dir = tmp.path();

        let sch_path = project_dir.join("test_sheet.kicad_sch");
        std::fs::write(
            &sch_path,
            "(kicad_sch\n  (version 20250610)\n  (generator \"copperpour\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n  )\n)\n",
        )
        .unwrap();

        let cache_dir = easyeda_cache_dir().unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        let mock_lcsc_id = "C8888888";
        let mock_bundle = json!({
            "title": "PLACED-PART",
            "description": "Mock Part for Placement",
            "dataStr": {
                "head": {
                    "x": 400.0,
                    "y": 290.0,
                    "c_para": {
                        "pre": "U?",
                        "name": "PLACED-PART",
                        "package": "PLACED-PKG",
                        "Manufacturer": "TestMfr",
                        "Manufacturer Part": "PLACED-PART",
                        "JLCPCB Part Class": "Basic Part"
                    }
                },
                "shape": [
                    "P~show~0~1~380~95~180~gge1~0^^380~95^^M380,95h10~#880000^^1~393.7~99~0~P1~start^^1~389.5~94~0~1~end"
                ]
            },
            "packageDetail": {
                "title": "PLACED-PKG",
                "dataStr": {
                    "head": {
                        "x": 100.0,
                        "y": 100.0,
                        "c_para": {
                            "package": "PLACED-PKG"
                        }
                    },
                    "shape": [
                        "PAD~RECT~100.0~100.0~1.0~2.0~1~~1~0~100 100~0"
                    ]
                }
            }
        });
        std::fs::write(
            cache_dir.join(format!("{mock_lcsc_id}.json")),
            serde_json::to_string(&mock_bundle).unwrap(),
        )
        .unwrap();

        let ctx = test_ctx();
        let args = json!({
            "project_dir": project_dir.display().to_string(),
            "lcsc_id": mock_lcsc_id,
            "library_name": "place_lib",
            "schematic": sch_path.display().to_string(),
            "x": 120.0,
            "y": 80.0,
            "reference": "U10"
        });

        let result = handle_import_jlcpcb_part(&args, &ctx).await.unwrap();
        assert!(!result.is_error);

        let ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text response");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["success"], true);
        assert!(body.get("placement").is_some());

        // Verify the schematic contains the placed symbol with custom fields
        let sch = copperpour_schematic_editor::Schematic::load(&sch_path).unwrap();
        let u10 = sch.symbols.by_reference("U10").expect("U10 placed");
        assert_eq!(u10.property("LCSC"), Some("C8888888"));
        assert_eq!(u10.property("MPN"), Some("PLACED-PART"));
        assert_eq!(u10.property("Manufacturer"), Some("TestMfr"));
    }

    #[test]
    fn parse_easyeda_3d_model_prefers_child_nodes_over_stale_c_origin() {
        // Real EasyEDA footprints like C20526 can have stale c_origin coordinates far off-pad
        // while childNodes outline sits centered on the footprint pads.
        let shapes = vec![
            json!("PAD~RECT~100.0~100.0~1.0~2.0~1~~1~0~100 100~0"),
            json!(concat!(
                "SVGNODE~{\"attrs\":{",
                "\"c_etype\":\"outline3D\",",
                "\"uuid\":\"abc123def456\",",
                "\"c_origin\":\"-3292,3420\",",
                "\"z\":\"-3.5433\",",
                "\"c_rotation\":\"0,0,180\"",
                "},\"childNodes\":[{\"attrs\":{",
                "\"points\":\"95 90 105 90 105 110 95 110\"",
                "}}]}"
            )),
        ];

        let spec = parse_easyeda_3d_model(&shapes, 100.0, 100.0).expect("outline3D parsed");
        assert_eq!(spec.uuid, "abc123def456");
        assert!((spec.target_center_mm[0] - 0.0).abs() < 1e-6);
        assert!((spec.target_center_mm[1] - 0.0).abs() < 1e-6);
        assert!((spec.z_mm - (-3.5433 * 0.254)).abs() < 1e-6);
        assert_eq!(spec.c_rotation_deg, [0.0, 0.0, 180.0]);
    }

    #[test]
    fn parse_easyeda_3d_model_falls_back_to_c_origin_and_handles_missing() {
        let shapes_fallback = vec![json!(concat!(
            "SVGNODE~{\"attrs\":{",
            "\"c_etype\":\"outline3D\",",
            "\"uuid\":\"u123\",",
            "\"c_origin\":\"110,90\",",
            "\"z\":0,",
            "\"c_rotation\":\"90,0,270\"",
            "}}"
        ))];
        let spec = parse_easyeda_3d_model(&shapes_fallback, 100.0, 100.0).expect("fallback origin");
        assert!((spec.target_center_mm[0] - 2.54).abs() < 1e-6);
        assert!((spec.target_center_mm[1] - 2.54).abs() < 1e-6);
        assert_eq!(spec.c_rotation_deg, [90.0, 0.0, 270.0]);

        let shapes_missing = vec![json!(
            "SVGNODE~{\"attrs\":{\"c_etype\":\"outline3D\",\"uuid\":\"   \"}}"
        )];
        assert!(parse_easyeda_3d_model(&shapes_missing, 100.0, 100.0).is_none());
        assert!(parse_easyeda_3d_model(&[], 100.0, 100.0).is_none());
    }

    #[test]
    fn compute_kicad_3d_transform_applies_rotation_centering_and_z() {
        // Off-center box spanning X:[0, 2], Y:[-3, -1], Z:[-0.4, 0.6] rotated 180 around Z
        // -> rotated spans X:[-2, 0], Y:[1, 3], Z:[-0.4, 0.6] (center (-1, 2), min_z -0.4)
        // With target_center (0, 0) and z_mm = 0 -> offset = (1.0, -2.0, 0.4), rot = (0, 0, 180)
        let obj = "\
v 0 -3 -0.4
v 2 -1 0.6
f 1 2 1
";
        let spec = Easyeda3dSpec {
            uuid: "u".to_string(),
            target_center_mm: [0.0, 0.0],
            z_mm: 0.0,
            c_rotation_deg: [0.0, 0.0, 180.0],
        };
        let (offset, rot) = compute_kicad_3d_transform(&spec, Some(obj)).unwrap();
        assert_eq!(offset, [1.0, -2.0, 0.4]);
        assert_eq!(rot, [0.0, 0.0, 180.0]);

        // Positive CCW 90 -> KiCad CW 270; negative z_mm lifts pins to PCB surface
        let spec_rot90 = Easyeda3dSpec {
            uuid: "u".to_string(),
            target_center_mm: [0.5, -0.5],
            z_mm: -0.9,
            c_rotation_deg: [0.0, 0.0, 90.0],
        };
        assert!(compute_kicad_3d_transform(&spec_rot90, None).is_none());
    }

    #[test]
    fn is_step_bytes_checks_iso_10303_header() {
        assert!(is_step_bytes(
            b"ISO-10303-21;\nHEADER;ENDSEC;\nDATA;ENDSEC;\nEND-ISO-10303-21;"
        ));
        assert!(!is_step_bytes(b"  \r\n\tISO-10303-21;"));
        assert!(!is_step_bytes(b"v 0 0 0\nf 1 2 3\n"));
        assert!(!is_step_bytes(b"<html>404 Not Found</html>"));
    }

    #[test]
    fn obj_to_vrml_converts_mesh_materials_and_scale() {
        let obj = "\
newmtl red_body
Kd 0.8 0.1 0.1
Ks 0.2 0.2 0.2
d 0.75
usemtl red_body
v 0 0 0
v 2 0 0
v 2 1 0
v 0 1 0
f 1/1/1 2/1/1 3/1/1 4/1/1
";
        let wrl = obj_to_vrml(obj).expect("valid VRML output");
        assert!(wrl.starts_with("#VRML V2.0 utf8"));
        assert!(wrl.contains("scale 0.3937007874 0.3937007874 0.3937007874"));
        assert!(wrl.contains("diffuseColor 0.8000 0.1000 0.1000"));
        assert!(wrl.contains("transparency 0.2500"));
        assert!(wrl.contains("0,1,2,3,-1"));

        assert!(obj_to_vrml("v 0 0 0\n").is_none());
        assert!(obj_to_vrml("").is_none());
    }

    #[tokio::test]
    async fn handle_import_jlcpcb_part_refuses_non_boolean_include_3d() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = test_ctx();
        let args = json!({
            "project_dir": tmp.path().display().to_string(),
            "lcsc_id": "C8888888",
            "include_3d": "yes"
        });
        let res = handle_import_jlcpcb_part(&args, &ctx).await.unwrap();
        assert!(res.is_error, "non-boolean include_3d must be refused");
        let ToolContent::Text { text } = &res.content[0] else {
            panic!("expected text error response");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "invalid_argument");
    }

    #[tokio::test]
    async fn handle_import_jlcpcb_part_include_3d_reports_not_available_when_missing_outline3d() {
        let tmp = tempfile::tempdir().unwrap();
        let project_dir = tmp.path();

        let cache_dir = easyeda_cache_dir().unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        let mock_lcsc_id = "C7777777";
        let cache_file = cache_dir.join(format!("{mock_lcsc_id}.json"));
        let mock_bundle = json!({
            "title": "NO3D-PART",
            "description": "Mock Part Without 3D",
            "dataStr": {
                "head": {
                    "x": 400.0,
                    "y": 290.0,
                    "c_para": {
                        "pre": "R?",
                        "name": "NO3D-PART",
                        "package": "NO3D-PKG"
                    }
                },
                "shape": [
                    "P~show~0~1~380~95~180~gge1~0^^380~95^^M380,95h10~#880000^^1~393.7~99~0~P1~start^^1~389.5~94~0~1~end"
                ]
            },
            "packageDetail": {
                "title": "NO3D-PKG",
                "dataStr": {
                    "head": {
                        "x": 100.0,
                        "y": 100.0,
                        "c_para": { "package": "NO3D-PKG" }
                    },
                    "shape": [
                        "PAD~RECT~100.0~100.0~1.0~2.0~1~~1~0~100 100~0"
                    ]
                }
            }
        });
        std::fs::write(&cache_file, serde_json::to_string(&mock_bundle).unwrap()).unwrap();

        let ctx = test_ctx();
        let args = json!({
            "project_dir": project_dir.display().to_string(),
            "lcsc_id": mock_lcsc_id,
            "library_name": "no3d_lib",
            "include_3d": true
        });
        let result = handle_import_jlcpcb_part(&args, &ctx).await;
        let _ = std::fs::remove_file(&cache_file);
        let result = result.unwrap();
        assert!(!result.is_error);

        let ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text response");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["success"], true);
        assert_eq!(body["model_3d"]["status"], "not_available");
    }

    #[tokio::test]
    async fn wrl_conversion_and_footprint_attachment_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let fp_path = tmp.path().join("TEST_PKG.kicad_mod");
        std::fs::write(
            &fp_path,
            "(footprint \"TEST_PKG\"\n  (layer \"F.Cu\")\n  (pad \"1\" smd rect (at 0 0) (size 1 1) (layers \"F.Cu\"))\n)\n",
        )
        .unwrap();

        let obj = "newmtl body\nKd 0.2 0.2 0.2\nusemtl body\nv -1 -2 0\nv 1 2 1\nf 1 2 1\n";
        let wrl = obj_to_vrml(obj).expect("wrl generated");
        let models_dir = tmp.path().join("3dmodels");
        std::fs::create_dir_all(&models_dir).unwrap();
        std::fs::write(models_dir.join("TEST_PKG.wrl"), wrl).unwrap();

        let spec = Easyeda3dSpec {
            uuid: "u".to_string(),
            target_center_mm: [0.5, -0.5],
            z_mm: 0.0,
            c_rotation_deg: [0.0, 0.0, 180.0],
        };
        let (offset, rot) = compute_kicad_3d_transform(&spec, Some(obj)).unwrap();

        let ctx = test_ctx();
        let res = crate::tools::footprint_models::handle_set_footprint_models(
            &json!({
                "footprint_path": fp_path.display().to_string(),
                "mode": "replace",
                "models": [{
                    "path": "${KIPRJMOD}/3dmodels/TEST_PKG.wrl",
                    "offset": { "x": offset[0], "y": offset[1], "z": offset[2] },
                    "rotate": { "x": rot[0], "y": rot[1], "z": rot[2] }
                }]
            }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!res.is_error);

        let updated = std::fs::read_to_string(&fp_path).unwrap();
        assert!(updated.contains("(model \"${KIPRJMOD}/3dmodels/TEST_PKG.wrl\""));
        // The model block is in KiCad's nested layout (#715); read it flat.
        let flat = updated
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace(" )", ")");
        assert!(flat.contains("(offset (xyz 0.5 -0.5 0))"), "{updated}");
        assert!(flat.contains("(rotate (xyz 0 0 180))"), "{updated}");
    }
}

#[cfg(test)]
#[path = "easyeda_3d_tests.rs"]
mod model_tests;
