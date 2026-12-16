//! A custom pad's shape: its `(options …)` and `(primitives …)`, read and
//! written as KiCad 10 does (`PCB_IO_KICAD_SEXPR::format( const PAD* )`,
//! `pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr.cpp:1951-2066`, 10.0.8).
//!
//! One model for the library tools (#675) and the board paths (#679), as the
//! maintainer asked on both. The primitives use `set_footprint_graphics`' item
//! vocabulary and validators, in the pad's own coordinates: relative to its
//! anchor and unrotated, as KiCad stores them. The pad's `size` is the
//! anchor's size and is not part of this model.

use super::footprint_graphics::{Fill, FootprintGraphic, Point};
use anyhow::Context as _;
use copperpour_schematic_editor::types::fmt_f64;
use copperpour_sexp::SexpNode;
use serde::{Deserialize, Serialize};

pub fn file_pad_drill(pad: &copperpour_sexp::SexpNode) -> Option<copperpour_ipc::IpcPadDrill> {
    let drill = pad.find("drill")?;
    let oval = drill.get(1).and_then(copperpour_sexp::SexpNode::as_str) == Some("oval");
    let first = if oval { 2 } else { 1 };
    let x = drill.get_f64(first)?;
    let y = drill.get_f64(first + 1).unwrap_or(x);
    let offset = drill.find("offset").and_then(|offset| {
        Some(copperpour_ipc::IpcVector2 {
            x: offset.get_f64(1)?,
            y: offset.get_f64(2)?,
        })
    });
    Some(copperpour_ipc::IpcPadDrill {
        shape: Some(if oval { "oval" } else { "circle" }.to_string()),
        size: Some(copperpour_ipc::IpcVector2 { x, y }),
        offset,
        // The serialized pad drill does not independently name a layer span.
        // Do not turn the pad's wildcard/copper layer list into measured drill
        // endpoints; live IPC provides those when KiCad exposes them.
        start_layer: None,
        end_layer: None,
    })
}

/// Parse the geometry KiCad saved for one pad and express it in the same typed
/// shape returned by the live IPC path.
///
/// `x`, `y`, and `rotation_deg` are already in the caller's declared coordinate
/// space: board-space for `get_component_pads`, footprint-local for library
/// inspection.  Keeping this serializer shared prevents the two file readers
/// from drifting as new native pad fields are exposed.
pub fn pad_info_from_sexp(
    pad: &copperpour_sexp::SexpNode,
    x: f64,
    y: f64,
    rotation_deg: f64,
    net: String,
) -> anyhow::Result<copperpour_ipc::IpcPad> {
    let number = pad
        .get(1)
        .and_then(copperpour_sexp::SexpNode::as_str)
        .context("pad has no readable number")?
        .to_string();
    let pad_type = pad
        .get(2)
        .and_then(copperpour_sexp::SexpNode::as_str)
        .and_then(|kind| {
            match kind {
                "thru_hole" => Some("thru_hole"),
                "smd" => Some("smd"),
                "connect" => Some("edge_connector"),
                "np_thru_hole" => Some("np_thru_hole"),
                _ => None,
            }
            .map(str::to_string)
        });
    let shape = pad
        .get(3)
        .and_then(copperpour_sexp::SexpNode::as_str)
        .and_then(|shape| {
            matches!(
                shape,
                "circle"
                    | "rect"
                    | "oval"
                    | "trapezoid"
                    | "roundrect"
                    | "chamfered_rect"
                    | "custom"
            )
            .then(|| shape.to_string())
        });
    let size = pad.find("size").and_then(|size| {
        Some(copperpour_ipc::IpcVector2 {
            x: size.get_f64(1)?,
            y: size.get_f64(2)?,
        })
    });
    let layers: Vec<String> = pad
        .find("layers")
        .and_then(copperpour_sexp::SexpNode::children)
        .unwrap_or_default()
        .iter()
        .skip(1)
        .filter_map(copperpour_sexp::SexpNode::as_str)
        .map(str::to_string)
        .collect();
    // The pad's shape offset, the same fact the live read reports on each
    // copper layer. KiCad nests it inside the `(drill …)` child, even on an
    // SMD pad whose drill names no size; a direct `(offset …)` child is not
    // a form KiCad writes, and is kept as a fallback.
    let offset = pad
        .find("drill")
        .and_then(|drill| drill.find("offset"))
        .or_else(|| pad.find("offset"))
        .and_then(|offset| {
            Some(copperpour_ipc::IpcVector2 {
                x: offset.get_f64(1)?,
                y: offset.get_f64(2)?,
            })
        });
    let corner_rounding_ratio = pad
        .find("roundrect_rratio")
        .and_then(|node| node.get_f64(1));
    let chamfer_ratio = pad.find("chamfer_ratio").and_then(|node| node.get_f64(1));
    let copper_layers = layers
        .iter()
        .filter(|layer| layer.as_str() == "*.Cu" || layer.ends_with(".Cu"))
        .map(|layer| copperpour_ipc::IpcPadLayerGeometry {
            layer: layer.clone(),
            shape: shape.clone(),
            size: size.clone(),
            offset: offset.clone(),
            corner_rounding_ratio,
            chamfer_ratio,
        })
        .collect();
    let uuid = pad
        .find_str("uuid")
        .filter(|uuid| !uuid.is_empty())
        .map(str::to_string);

    Ok(copperpour_ipc::IpcPad {
        uuid,
        number,
        x,
        y,
        net,
        layers,
        pad_type,
        rotation_deg: Some(rotation_deg),
        shape,
        size,
        drill: file_pad_drill(pad),
        copper_layers,
    })
}

/// The anchor shape KiCad merges with the primitives (`(anchor …)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Anchor {
    Circle,
    Rect,
}

/// The outline KiCad uses for a custom pad's clearance in zones
/// (`(clearance …)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Clearance {
    #[default]
    Outline,
    Convexhull,
}

/// A custom pad's anchor, clearance option and primitives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomPadShape {
    pub anchor: Anchor,
    #[serde(default)]
    pub clearance: Clearance,
    pub primitives: Vec<FootprintGraphic>,
}

impl CustomPadShape {
    /// Read a custom pad's shape from its `(pad …)` node. Every clause is
    /// either represented or refused, so a shape read here and written back
    /// is the shape KiCad has. Without `(options …)`, KiCad's defaults apply:
    /// a circle anchor (`PAD::PAD`, `pcbnew/pad.cpp:95`) and the outline
    /// clearance (`PADSTACK::PADSTACK`, `pcbnew/padstack.cpp:49`).
    pub fn from_pad(pad: &SexpNode) -> Result<Self, String> {
        let mut anchor = Anchor::Circle;
        let mut clearance = Clearance::Outline;
        if let Some(options) = only_child(pad, "options")? {
            for option in items(options) {
                match option.head() {
                    Some("anchor") => {
                        anchor = match single_word(option, "anchor")? {
                            "circle" => Anchor::Circle,
                            "rect" => Anchor::Rect,
                            other => return Err(format!("unknown custom pad anchor '{other}'")),
                        }
                    }
                    Some("clearance") => {
                        clearance = match single_word(option, "clearance")? {
                            "outline" => Clearance::Outline,
                            "convexhull" => Clearance::Convexhull,
                            other => return Err(format!("unknown custom pad clearance '{other}'")),
                        }
                    }
                    other => {
                        return Err(format!(
                            "custom pad option '{}' is not supported",
                            other.unwrap_or("?")
                        ))
                    }
                }
            }
        }
        let primitives =
            only_child(pad, "primitives")?.ok_or("the custom pad has no primitives")?;
        let primitives = items(primitives)
            .enumerate()
            .map(|(index, item)| {
                read_primitive(item).map_err(|reason| format!("primitive {index}: {reason}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if primitives.is_empty() {
            return Err("the custom pad has no primitives".to_string());
        }
        Ok(Self {
            anchor,
            clearance,
            primitives,
        })
    }

    /// Read and validate a shape given as JSON, in `set_footprint_graphics`'
    /// item vocabulary. The error names the field.
    ///
    /// Every coordinate, radius and width is snapped to KiCad's 1 nm grid, as
    /// KiCad's own footprint editor stores it, so a computed value such as
    /// `0.1 + 0.2` is written as `0.3` and reads back as given (#694 review).
    /// A primitive that rounding makes invalid, such as a line whose ends
    /// meet, is refused with the field named.
    pub fn from_json(value: &serde_json::Value) -> Result<Self, (String, String)> {
        let mut shape: Self = serde_json::from_value(value.clone())
            .map_err(|error| (String::new(), error.to_string()))?;
        if shape.primitives.is_empty() {
            return Err((
                "primitives".to_string(),
                "a custom pad needs at least one primitive".to_string(),
            ));
        }
        for (index, primitive) in shape.primitives.iter_mut().enumerate() {
            primitive
                .validate_and_normalize()
                .map_err(|reason| (format!("primitives[{index}]"), reason))?;
            snap_to_nanometres(primitive);
            primitive.validate_and_normalize().map_err(|reason| {
                (
                    format!("primitives[{index}]"),
                    format!("{reason} once rounded to KiCad's 1 nm grid"),
                )
            })?;
        }
        Ok(shape)
    }

    /// The shape as KiCad 10's pad message carries it, for building a pad
    /// over IPC (#679). The message has no field for the clearance option and
    /// KiCad gives such a pad the outline, so `convexhull` is refused rather
    /// than placed with a different zone clearance from the library.
    pub fn to_ipc(&self) -> Result<copperpour_ipc::IpcCustomPadShape, String> {
        use copperpour_ipc::IpcPadPrimitive;
        if self.clearance == Clearance::Convexhull {
            return Err(
                "its (clearance convexhull) has no field in KiCad 10's pad message, \
                        which gives the pad the outline clearance"
                    .to_string(),
            );
        }
        let xy = |point: &Point| (point.x, point.y);
        let filled = |fill: &Fill| matches!(fill, Fill::Solid);
        let primitives: Vec<IpcPadPrimitive> = self
            .primitives
            .iter()
            .map(|primitive| match primitive {
                FootprintGraphic::Line {
                    start,
                    end,
                    stroke_width_mm,
                } => IpcPadPrimitive::Segment {
                    start: xy(start),
                    end: xy(end),
                    width: *stroke_width_mm,
                },
                FootprintGraphic::Arc {
                    start,
                    mid,
                    end,
                    stroke_width_mm,
                } => IpcPadPrimitive::Arc {
                    start: xy(start),
                    mid: xy(mid),
                    end: xy(end),
                    width: *stroke_width_mm,
                },
                FootprintGraphic::Rect {
                    start,
                    end,
                    stroke_width_mm,
                    fill,
                } => IpcPadPrimitive::Rectangle {
                    start: xy(start),
                    end: xy(end),
                    width: *stroke_width_mm,
                    filled: filled(fill),
                },
                FootprintGraphic::Circle {
                    center,
                    radius_mm,
                    stroke_width_mm,
                    fill,
                } => IpcPadPrimitive::Circle {
                    center: xy(center),
                    radius: *radius_mm,
                    width: *stroke_width_mm,
                    filled: filled(fill),
                },
                FootprintGraphic::Poly {
                    points,
                    stroke_width_mm,
                    fill,
                } => IpcPadPrimitive::Polygon {
                    points: points.iter().map(xy).collect(),
                    width: *stroke_width_mm,
                    filled: filled(fill),
                },
            })
            .collect();
        // Each point and width in KiCad's coordinate range before it is
        // narrowed to nanometres, so a flip can negate it.
        for (index, primitive) in primitives.iter().enumerate() {
            let (points, width) = match primitive {
                IpcPadPrimitive::Segment { start, end, width }
                | IpcPadPrimitive::Rectangle {
                    start, end, width, ..
                } => (vec![*start, *end], width),
                IpcPadPrimitive::Arc {
                    start,
                    mid,
                    end,
                    width,
                } => (vec![*start, *mid, *end], width),
                IpcPadPrimitive::Circle {
                    center,
                    radius,
                    width,
                    ..
                } => (vec![*center, (center.0 + radius, center.1)], width),
                IpcPadPrimitive::Polygon { points, width, .. } => (points.clone(), width),
            };
            if points
                .into_iter()
                .flat_map(|(x, y)| [x, y])
                .chain([*width])
                .any(|mm| (mm * 1e6).round().abs() > f64::from(i32::MAX - 10))
            {
                return Err(format!(
                    "primitive {index} is outside KiCad's coordinate range"
                ));
            }
        }
        Ok(copperpour_ipc::IpcCustomPadShape {
            anchor: match self.anchor {
                Anchor::Circle => copperpour_ipc::IpcCustomPadAnchor::Circle,
                Anchor::Rect => copperpour_ipc::IpcCustomPadAnchor::Rect,
            },
            primitives,
        })
    }

    /// The shape as JSON, the form [`Self::from_json`] reads.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).expect("a custom pad shape serializes")
    }

    /// `(options …)` as KiCad writes it for a pad child whose line is
    /// indented by `depth` tabs. The first line's indentation is the caller's.
    pub fn options_sexp(&self, depth: usize) -> String {
        let clearance = match self.clearance {
            Clearance::Outline => "outline",
            Clearance::Convexhull => "convexhull",
        };
        let anchor = match self.anchor {
            Anchor::Circle => "circle",
            Anchor::Rect => "rect",
        };
        let inner = tabs(depth + 1);
        format!(
            "(options\n{inner}(clearance {clearance})\n{inner}(anchor {anchor})\n{})",
            tabs(depth)
        )
    }

    /// `(primitives …)` as KiCad writes it for a pad child whose line is
    /// indented by `depth` tabs. The first line's indentation is the caller's.
    pub fn primitives_sexp(&self, depth: usize) -> String {
        let mut out = String::from("(primitives\n");
        for primitive in &self.primitives {
            out.push_str(&tabs(depth + 1));
            out.push_str(&primitive_sexp(primitive, depth + 1));
            out.push('\n');
        }
        out.push_str(&tabs(depth));
        out.push(')');
        out
    }
}

/// The JSON schema of a custom pad's shape, as [`CustomPadShape::from_json`]
/// reads it: `set_footprint_graphics`' items plus the anchor and clearance.
pub fn custom_shape_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "description": "A custom pad's shape, replacing its whole primitive list. Primitives are in the pad's own coordinates, relative to its anchor and unrotated, as KiCad stores them; the pad's width and height are the anchor's size. Coordinates, radii and widths are rounded to KiCad's 1 nm grid. KiCad's DRC reports a shape whose anchor and primitives do not merge into one polygon (DRCE_PADSTACK_INVALID, 'custom pad shape must resolve to a single polygon'); this tool does not check that.",
        "properties": {
            "anchor": { "type": "string", "enum": ["circle", "rect"] },
            "clearance": {
                "type": "string",
                "enum": ["outline", "convexhull"],
                "default": "outline",
                "description": "The outline KiCad uses for the pad's clearance in zones."
            },
            "primitives": super::footprint_graphics::graphics_schema_with_fill(&["none", "solid"])
        },
        "required": ["anchor", "primitives"],
        "additionalProperties": false
    })
}

/// A block written by [`CustomPadShape::options_sexp`] or
/// [`CustomPadShape::primitives_sexp`] on one line, for a pad written on one
/// line (older files, `create_footprint`).
pub fn inline(block: &str) -> String {
    block
        .lines()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" ")
        .replace(" )", ")")
}

/// A length in millimetres on KiCad's 1 nm grid, without a negative zero.
fn nanometres(value: f64) -> f64 {
    let snapped = (value * 1e6).round() / 1e6;
    if snapped == 0.0 {
        0.0
    } else {
        snapped
    }
}

/// Snap every coordinate, radius and width of `primitive` to 1 nm.
fn snap_to_nanometres(primitive: &mut FootprintGraphic) {
    let snap = |point: &mut Point| {
        point.x = nanometres(point.x);
        point.y = nanometres(point.y);
    };
    match primitive {
        FootprintGraphic::Line {
            start,
            end,
            stroke_width_mm,
        } => {
            snap(start);
            snap(end);
            *stroke_width_mm = nanometres(*stroke_width_mm);
        }
        FootprintGraphic::Arc {
            start,
            mid,
            end,
            stroke_width_mm,
        } => {
            snap(start);
            snap(mid);
            snap(end);
            *stroke_width_mm = nanometres(*stroke_width_mm);
        }
        FootprintGraphic::Rect {
            start,
            end,
            stroke_width_mm,
            ..
        } => {
            snap(start);
            snap(end);
            *stroke_width_mm = nanometres(*stroke_width_mm);
        }
        FootprintGraphic::Circle {
            center,
            radius_mm,
            stroke_width_mm,
            ..
        } => {
            snap(center);
            *radius_mm = nanometres(*radius_mm);
            *stroke_width_mm = nanometres(*stroke_width_mm);
        }
        FootprintGraphic::Poly {
            points,
            stroke_width_mm,
            ..
        } => {
            points.iter_mut().for_each(snap);
            *stroke_width_mm = nanometres(*stroke_width_mm);
        }
    }
}

/// The node's items after its head.
fn items(node: &SexpNode) -> impl Iterator<Item = &SexpNode> {
    node.children().unwrap_or_default().iter().skip(1)
}

/// The node's one direct child `tag`, if any; a second one is refused,
/// since KiCad's reader would keep one of them.
fn only_child<'a>(node: &'a SexpNode, tag: &str) -> Result<Option<&'a SexpNode>, String> {
    match node.find_all(tag).as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(one)),
        _ => Err(format!("({tag} …) appears more than once")),
    }
}

/// The one word of `(tag word)`.
fn single_word<'a>(node: &'a SexpNode, tag: &str) -> Result<&'a str, String> {
    match node.children().unwrap_or_default() {
        [_, word] => word
            .as_str()
            .ok_or_else(|| format!("({tag} …) is not a word")),
        _ => Err(format!("({tag} …) must hold one word")),
    }
}

/// One primitive, refusing any clause KiCad's writer does not produce for it.
fn read_primitive(item: &SexpNode) -> Result<FootprintGraphic, String> {
    let head = item.head().ok_or("a primitive has no type")?;
    let allowed: &[&str] = match head {
        "gr_line" => &["start", "end", "width"],
        "gr_arc" => &["start", "mid", "end", "width"],
        "gr_rect" => &["start", "end", "width", "fill"],
        "gr_circle" => &["center", "end", "width", "fill"],
        "gr_poly" => &["pts", "width", "fill"],
        "gr_curve" => return Err("Bezier curve primitives (gr_curve) are not supported".into()),
        "gr_bbox" | "gr_vector" => {
            return Err(format!("{head} is a KiCad proxy item, not a pad primitive"))
        }
        other => return Err(format!("unknown primitive type '{other}'")),
    };
    let mut seen = Vec::new();
    for clause in items(item) {
        let tag = clause
            .head()
            .ok_or_else(|| format!("{head} holds a bare value"))?;
        if !allowed.contains(&tag) {
            return Err(format!("{head} clause '{tag}' is not supported"));
        }
        if seen.contains(&tag) {
            return Err(format!("{head} clause '{tag}' appears more than once"));
        }
        seen.push(tag);
    }
    let width = item
        .find("width")
        .and_then(|width| width.get_f64(1))
        .ok_or_else(|| format!("{head} has no width"))?;
    let point = |tag: &str| -> Result<Point, String> {
        let node = item
            .find(tag)
            .ok_or_else(|| format!("{head} has no {tag}"))?;
        xy(node).ok_or_else(|| format!("{head} {tag} is not a point"))
    };
    // KiCad's reader (`parsePCB_SHAPE`, `pcb_io_kicad_sexpr_parser.cpp`,
    // 10.0.8): `yes` or `solid` fills, `no` or `none` does not. Without the
    // keyword, as in files from older writers and external generators, a
    // polygon is filled, and a rectangle or circle is filled when its width
    // is 0. KiCad's own writer always writes the keyword.
    let fill = || -> Result<Fill, String> {
        match item.find("fill").map(|fill| single_word(fill, "fill")) {
            Some(Ok("yes" | "solid")) => Ok(Fill::Solid),
            Some(Ok("no" | "none")) => Ok(Fill::None),
            Some(Ok(other)) => Err(format!("{head} fill '{other}' is not supported")),
            Some(Err(reason)) => Err(reason),
            None if head == "gr_poly" || width == 0.0 => Ok(Fill::Solid),
            None => Ok(Fill::None),
        }
    };
    let primitive = match head {
        "gr_line" => FootprintGraphic::Line {
            start: point("start")?,
            end: point("end")?,
            stroke_width_mm: width,
        },
        "gr_arc" => FootprintGraphic::Arc {
            start: point("start")?,
            mid: point("mid")?,
            end: point("end")?,
            stroke_width_mm: width,
        },
        "gr_rect" => FootprintGraphic::Rect {
            start: point("start")?,
            end: point("end")?,
            stroke_width_mm: width,
            fill: fill()?,
        },
        "gr_circle" => {
            let center = point("center")?;
            let end = point("end")?;
            // KiCad stores lengths in whole nanometres, so the radius it
            // means is the distance rounded to 1 nm, not its float error.
            let radius_mm = ((end.x - center.x).hypot(end.y - center.y) * 1e6).round() / 1e6;
            FootprintGraphic::Circle {
                center,
                radius_mm,
                stroke_width_mm: width,
                fill: fill()?,
            }
        }
        "gr_poly" => {
            let pts = item.find("pts").ok_or("gr_poly has no pts")?;
            let points = items(pts)
                .map(|node| match node.head() {
                    Some("xy") => xy(node).ok_or_else(|| "gr_poly point is not a point".into()),
                    // KiCad also writes arc segments in an outline. The
                    // shared vocabulary's polygon has points only; 3 of the
                    // 2,027 custom pads in KiCad 10.0.8's library use them.
                    Some("arc") => {
                        Err("gr_poly outlines with arc segments are not supported".to_string())
                    }
                    _ => Err("gr_poly pts holds something other than xy".to_string()),
                })
                .collect::<Result<Vec<_>, String>>()?;
            FootprintGraphic::Poly {
                points,
                stroke_width_mm: width,
                fill: fill()?,
            }
        }
        _ => unreachable!("every allowed head is handled above"),
    };
    // As KiCad wrote it: a polygon keeps a last point that repeats its first,
    // so the pad KiCad receives matches its library pad
    // (`primitiveNeedsUpdate`, `pcbnew/drc/drc_test_provider_library_parity.cpp`,
    // compares vertex counts; #1216).
    primitive.validate_as_read()?;
    Ok(primitive)
}

/// The point of `(tag x y)`.
fn xy(node: &SexpNode) -> Option<Point> {
    if node.children()?.len() != 3 {
        return None;
    }
    let point = Point {
        x: node.get_f64(1)?,
        y: node.get_f64(2)?,
    };
    (point.x.is_finite() && point.y.is_finite()).then_some(point)
}

fn tabs(depth: usize) -> String {
    "\t".repeat(depth)
}

fn point_clause(tag: &str, point: Point) -> String {
    format!("({tag} {} {})", fmt_f64(point.x), fmt_f64(point.y))
}

fn fill_word(fill: &Fill) -> &'static str {
    match fill {
        Fill::Solid => "yes",
        Fill::None => "no",
    }
}

/// One primitive as KiCad writes it, its own line indented by `depth` tabs.
fn primitive_sexp(primitive: &FootprintGraphic, depth: usize) -> String {
    let inner = tabs(depth + 1);
    let mut clauses = Vec::new();
    let head = match primitive {
        FootprintGraphic::Line {
            start,
            end,
            stroke_width_mm,
        } => {
            clauses.push(point_clause("start", *start));
            clauses.push(point_clause("end", *end));
            clauses.push(format!("(width {})", fmt_f64(*stroke_width_mm)));
            "gr_line"
        }
        FootprintGraphic::Arc {
            start,
            mid,
            end,
            stroke_width_mm,
        } => {
            clauses.push(point_clause("start", *start));
            clauses.push(point_clause("mid", *mid));
            clauses.push(point_clause("end", *end));
            clauses.push(format!("(width {})", fmt_f64(*stroke_width_mm)));
            "gr_arc"
        }
        FootprintGraphic::Rect {
            start,
            end,
            stroke_width_mm,
            fill,
        } => {
            clauses.push(point_clause("start", *start));
            clauses.push(point_clause("end", *end));
            clauses.push(format!("(width {})", fmt_f64(*stroke_width_mm)));
            clauses.push(format!("(fill {})", fill_word(fill)));
            "gr_rect"
        }
        FootprintGraphic::Circle {
            center,
            radius_mm,
            stroke_width_mm,
            fill,
        } => {
            let end = Point {
                x: center.x + radius_mm,
                y: center.y,
            };
            clauses.push(point_clause("center", *center));
            clauses.push(point_clause("end", end));
            clauses.push(format!("(width {})", fmt_f64(*stroke_width_mm)));
            clauses.push(format!("(fill {})", fill_word(fill)));
            "gr_circle"
        }
        FootprintGraphic::Poly {
            points,
            stroke_width_mm,
            fill,
        } => {
            clauses.push(format!(
                "(pts\n{}{}\n{inner})",
                tabs(depth + 2),
                xy_lines(points, depth + 2)
            ));
            clauses.push(format!("(width {})", fmt_f64(*stroke_width_mm)));
            clauses.push(format!("(fill {})", fill_word(fill)));
            "gr_poly"
        }
    };
    let mut out = format!("({head}");
    for clause in clauses {
        out.push('\n');
        out.push_str(&inner);
        out.push_str(&clause);
    }
    out.push('\n');
    out.push_str(&tabs(depth));
    out.push(')');
    out
}

/// A polygon's `(xy …)` list as KiCad's `Prettify` lays it out
/// (`common/io/kicad/kicad_io_utils.cpp`, 10.0.8): points share a line while
/// the column, counting each tab as one, is below 99
/// (`xySpecialCaseColumnLimit`); the next one starts a new line indented by
/// `depth` tabs.
fn xy_lines(points: &[Point], depth: usize) -> String {
    const XY_COLUMN_LIMIT: usize = 99;
    let mut out = String::new();
    let mut column = depth;
    for (index, point) in points.iter().enumerate() {
        let clause = point_clause("xy", *point);
        if index == 0 {
            column += clause.len();
            out.push_str(&clause);
        } else if column < XY_COLUMN_LIMIT {
            column += 1 + clause.len();
            out.push(' ');
            out.push_str(&clause);
        } else {
            out.push('\n');
            out.push_str(&tabs(depth));
            column = depth + clause.len();
            out.push_str(&clause);
        }
    }
    out
}

#[cfg(test)]
#[path = "pad_primitives_tests.rs"]
mod tests;
