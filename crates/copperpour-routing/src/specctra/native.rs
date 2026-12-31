//! Adopt KiCad-generated DSN by correlating it with the validated board.

use super::outline::closed_outline;
use super::writer::{kicad_text, offset_um, oval_spine, roundrect_outline, size_um};
use super::{
    DsnPinNames, ExportBundle, I64_UPPER_EXCLUSIVE, Manifest, ManifestPadstack, NM_PER_UM,
    PIN_POSITION_TOLERANCE_UM, PIN_TURN_TOLERANCE_DEGREES, PadShape, RoutingSnapshot, RuleAreaKind,
    UNUSED_VIA, class_name, dsn_resolution_nm, rounded_um, same_direction,
};
use anyhow::{Context, Result, bail};
use copperpour_sexp::geometry::point_segment_distance;
use copperpour_sexp::{SexpNode, parse_sexp};
use specctra::read::{ListTokenizer, ReadDsn};
use specctra::structure as dsn;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufReader, Cursor};

mod open_nets;
pub use open_nets::{OpenNets, open_nets};

impl RoutingSnapshot {
    pub fn adopt_native(&self, native_dsn: String) -> Result<ExportBundle> {
        let identity = self.identity()?;
        let baseline = self.bundle(
            String::new(),
            "KiCad-native board boundary; source revision bound, not flattened by the Rust writer",
        )?;
        // KiCad 10.0.8 and older write a fill-only rule area as a full keep-out,
        // which would forbid routing inside it: remove it before correlation (#81).
        let fill_only = self
            .rule_areas
            .iter()
            .filter(|area| area.kind == RuleAreaKind::FillOnly)
            .flat_map(|area| {
                area.layers.iter().map(|layer| {
                    (
                        RuleAreaKind::Keepout,
                        layer.clone(),
                        closed_outline(&area.outline),
                    )
                })
            })
            .collect::<Vec<_>>();
        let (native_dsn, dropped) = drop_native_fill_only_keepouts(native_dsn, &fill_only)?;
        let mut bundle = adopt_native_with_identity(baseline, identity, native_dsn)?;
        bundle.native_keepouts_dropped = dropped;
        Ok(bundle)
    }

    /// The same identities the existing native correlator checks, constructed
    /// from the validated board model rather than a Rust-generated DSN.
    pub(super) fn identity(&self) -> Result<DsnIdentity> {
        let mut padstacks = BTreeMap::new();
        for (key, name) in &self.padstack_names {
            let (offset_x, offset_y) = offset_um(key);
            let (size_x, size_y) = size_um(key);
            padstacks.insert(
                name.clone(),
                key.layers
                    .iter()
                    .map(|layer| {
                        Ok(match key.shape {
                            PadShape::Circle => DsnShapeIdentity::Circle {
                                layer: layer.clone(),
                                diameter: OrderedF64::new(size_x)?,
                                offset: (OrderedF64::new(offset_x)?, OrderedF64::new(offset_y)?),
                            },
                            PadShape::Rect => {
                                let (x, y) = (size_x / 2.0, size_y / 2.0);
                                DsnShapeIdentity::Rect {
                                    layer: layer.clone(),
                                    x1: OrderedF64::new(-x + offset_x)?,
                                    y1: OrderedF64::new(-y + offset_y)?,
                                    x2: OrderedF64::new(x + offset_x)?,
                                    y2: OrderedF64::new(y + offset_y)?,
                                }
                            }
                            PadShape::RoundRect => DsnShapeIdentity::Polygon {
                                layer: layer.clone(),
                                points: roundrect_outline(
                                    size_x,
                                    size_y,
                                    key.corner_radius_nm.unwrap_or(0) as f64 / super::NM_PER_UM,
                                )
                                .into_iter()
                                .map(|(x, y)| {
                                    Ok((
                                        OrderedF64::new(x + offset_x)?,
                                        OrderedF64::new(y + offset_y)?,
                                    ))
                                })
                                .collect::<Result<_>>()?,
                            },
                            PadShape::Oval => DsnShapeIdentity::Path {
                                layer: layer.clone(),
                                width: OrderedF64::new(size_x.min(size_y))?,
                                points: oval_spine(size_x, size_y)
                                    .into_iter()
                                    .map(|(x, y)| {
                                        Ok((
                                            OrderedF64::new(x + offset_x)?,
                                            OrderedF64::new(y + offset_y)?,
                                        ))
                                    })
                                    .collect::<Result<_>>()?,
                            },
                            // Never compared: `pad_geometry_matches` checks only its layers.
                            PadShape::Custom => DsnShapeIdentity::Polygon {
                                layer: layer.clone(),
                                points: Vec::new(),
                            },
                        })
                    })
                    .collect::<Result<_>>()?,
            );
        }
        for (rule, name) in &self.via_names {
            padstacks.insert(
                name.clone(),
                self.copper_layers
                    .iter()
                    .map(|layer| {
                        Ok(DsnShapeIdentity::Circle {
                            layer: layer.clone(),
                            diameter: OrderedF64::new(rule.via_diameter_nm as f64 / NM_PER_UM)?,
                            offset: (OrderedF64::ZERO, OrderedF64::ZERO),
                        })
                    })
                    .collect::<Result<_>>()?,
            );
        }
        let mut components = BTreeMap::new();
        for footprint in &self.footprints {
            let pins = footprint
                .pads
                .iter()
                .map(|pad| {
                    Ok((
                        pad.pin.clone(),
                        DsnPinIdentity {
                            padstack: self.padstack_names[&pad.padstack].clone(),
                            rotation: OrderedF64::new(pad.rotation_degrees)?,
                            x: OrderedF64::new(pad.x_um)?,
                            y: OrderedF64::new(pad.y_um)?,
                        },
                    ))
                })
                .collect::<Result<_>>()?;
            components.insert(
                footprint.reference.clone(),
                DsnPlacementIdentity {
                    image_name: footprint.image_name.clone(),
                    x: footprint.x_um,
                    y: footprint.y_um,
                    side: footprint.side.name().into(),
                    rotation: OrderedF64::new(footprint.rotation_degrees)?,
                    pins,
                },
            );
        }
        let mut planes = self
            .zones
            .iter()
            .flat_map(|zone| {
                zone.layers.iter().map(|layer| {
                    (
                        zone.net.clone(),
                        layer.clone(),
                        closed_outline(&zone.outline),
                    )
                })
            })
            .collect::<Vec<_>>();
        planes.sort();
        let mut keepouts = self
            .rule_areas
            .iter()
            .filter(|area| area.kind != RuleAreaKind::FillOnly)
            .flat_map(|area| {
                area.layers
                    .iter()
                    .map(|layer| (area.kind, layer.clone(), closed_outline(&area.outline)))
            })
            .collect::<Vec<_>>();
        keepouts.sort();
        Ok(DsnIdentity {
            layers: self.copper_layers.iter().cloned().enumerate().collect(),
            layer_types: self
                .copper_layers
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    (
                        i,
                        if self.power_layers.contains(name) {
                            "power"
                        } else {
                            "signal"
                        }
                        .into(),
                    )
                })
                .collect(),
            components,
            nets: self
                .net_pins
                .iter()
                .map(|(n, p)| (n.clone(), p.iter().cloned().collect()))
                .collect(),
            classes: self
                .class_nets
                .iter()
                .enumerate()
                .map(|(i, (rule, nets))| {
                    (
                        class_name(i),
                        DsnClassIdentity {
                            nets: nets.iter().cloned().collect(),
                            via_name: self.via_names[rule].clone(),
                            width_nm: rule.track_width_nm,
                            clearance_nm: rule.clearance_nm,
                        },
                    )
                })
                .collect(),
            listed_vias: self.via_names.values().cloned().collect(),
            padstacks,
            planes,
            keepouts,
            zone_wires: Vec::new(),
            zone_windows: Vec::new(),
        })
    }
}

/// Compatibility test entry point for the existing Rust/native differential
/// corpus. Production adopts against RoutingSnapshot::identity, without first
/// generating a Rust DSN or checking its outline.
/// Its baseline is read from the Rust DSN text, whose numbers `kicad_text` has rounded to six
/// figures.
#[cfg(any(test, feature = "test-support"))]
pub fn adopt_native_dsn(baseline: ExportBundle, native_dsn: String) -> Result<ExportBundle> {
    let tree = parse_dsn_sexp(&baseline.dsn).context("parse Copperpour baseline DSN")?;
    adopt_native_with_identity(baseline, dsn_identity(&tree)?, native_dsn)
}

fn adopt_native_with_identity(
    mut baseline: ExportBundle,
    baseline_identity: DsnIdentity,
    native_dsn: String,
) -> Result<ExportBundle> {
    let mut manifest: Manifest =
        serde_json::from_str(&baseline.manifest).context("parse baseline routing manifest")?;
    // Adoption does not use the keep-outs KiCad writes for holes, and KiCad writes a keep-out
    // for a non-plated hole only as a circle of the drill's x size plus twice the hole
    // clearance, for a pad of circular shape (specctra_export.cpp:213, :630-633): a slot is
    // covered only when x is its longer side, and a slot with copper layers is a pad. The
    // Rust DSN keeps the router clear of the slot, so a board with one is refused here.
    if let Some(component) = manifest.components.iter().find(|component| {
        component
            .holes
            .iter()
            .any(|hole| hole.drill_length_um.is_some())
    }) {
        bail!(
            "KiCad's native DSN has no keep-out for the non-plated slot of {}; export it with the Rust writer",
            component.reference
        );
    }
    validate_dsn_syntax(&native_dsn, "KiCad native DSN")?;
    let native_tree = parse_dsn_sexp(&native_dsn).context("parse KiCad native DSN")?;
    let native_identity = dsn_identity(&native_tree)?;
    let pin_renames = correlate_repeated_pins(&manifest, &baseline_identity, &native_identity)?;

    let layer_names = correlate_layers(&baseline_identity, &native_identity)?;
    let (net_classes, via_names) = correlate_classes(&baseline_identity, &native_identity)?;
    let unused_vias = unused_vias(&baseline_identity, &native_identity)?;
    let pad_models = manifest
        .padstacks
        .iter()
        .filter(|padstack| matches!(padstack.shape, PadShape::RoundRect | PadShape::Custom))
        .map(|padstack| (padstack.name.as_str(), padstack))
        .collect();
    let padstack_names = correlate_components(
        &baseline_identity,
        &native_identity,
        &pad_models,
        &pin_renames,
    )?;
    validate_native_nets(&baseline_identity, &native_identity, &pin_renames)?;
    if !zones_match(&baseline_identity, &native_identity) {
        bail!("native DSN changed the copper-zone planes");
    }
    refuse_unknown_zone_windows(&native_identity.zone_windows, &manifest)?;
    if baseline_identity.keepouts != native_identity.keepouts {
        bail!("native DSN changed the rule-area keep-outs");
    }

    for layer in &mut manifest.layers {
        layer.dsn_name = layer_names
            .get(&layer.dsn_name)
            .with_context(|| format!("native DSN omitted layer '{}'", layer.dsn_name))?
            .clone();
    }
    for component in &mut manifest.components {
        let native = native_identity
            .components
            .get(&component.reference)
            .with_context(|| format!("native DSN omitted component '{}'", component.reference))?;
        component.image_name = native.image_name.clone();
        for pin in &mut component.pads {
            if let Some(native_pin) = pin_renames.get(&pin.dsn_pin) {
                pin.dsn_pin = native_pin.clone();
            }
            pin.padstack_name = padstack_names
                .get(&pin.padstack_name)
                .with_context(|| {
                    format!(
                        "native DSN omitted padstack mapping for {}-{}",
                        component.reference, pin.pad_number
                    )
                })?
                .clone();
        }
    }
    for net in &mut manifest.nets {
        for pin in &mut net.pins {
            if let Some(native_pin) = pin_renames.get(pin) {
                *pin = native_pin.clone();
            }
        }
        net.pins.sort();
        net.class_name = net_classes
            .get(&net.name)
            .with_context(|| format!("native DSN omitted class mapping for '{}'", net.name))?
            .clone();
    }
    for padstack in &mut manifest.padstacks {
        let mapping = if padstack.purpose == "via" {
            &via_names
        } else {
            &padstack_names
        };
        padstack.name = mapping
            .get(&padstack.name)
            .with_context(|| format!("native DSN omitted padstack '{}'", padstack.name))?
            .clone();
    }
    manifest.padstacks.extend(unused_vias);
    manifest
        .padstacks
        .sort_by(|left, right| left.name.cmp(&right.name));
    // KiCad names a via by its size, so classes that share one share its name.
    manifest.padstacks.dedup();
    refuse_repeated_padstack_names(&manifest.padstacks)?;
    if !pin_renames.is_empty() {
        manifest.dsn_pin_names = DsnPinNames::Kicad;
    }
    baseline.class_count = native_identity.classes.len();
    baseline.manifest =
        serde_json::to_string_pretty(&manifest).context("serialize native routing manifest")?;
    baseline.dsn = native_dsn;
    Ok(baseline)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DsnPlacementIdentity {
    image_name: String,
    x: i64,
    y: i64,
    side: String,
    rotation: OrderedF64,
    pins: BTreeMap<String, DsnPinIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DsnPinIdentity {
    padstack: String,
    rotation: OrderedF64,
    x: OrderedF64,
    y: OrderedF64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct OrderedF64(u64);

impl OrderedF64 {
    /// Zero, the bits of `0.0`.
    const ZERO: Self = Self(0);

    pub(super) fn new(value: f64) -> Result<Self> {
        if !value.is_finite() {
            bail!("DSN contains a non-finite number");
        }
        // `-0.0 + 0.0` is `0.0`, so both zeros compare equal.
        Ok(Self((value + 0.0).to_bits()))
    }

    fn value(self) -> f64 {
        f64::from_bits(self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DsnClassIdentity {
    nets: BTreeSet<String>,
    via_name: String,
    width_nm: i64,
    clearance_nm: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DsnShapeIdentity {
    Circle {
        layer: String,
        diameter: OrderedF64,
        /// The centre's offset in the padstack; zero when KiCad writes none.
        offset: (OrderedF64, OrderedF64),
    },
    Rect {
        layer: String,
        x1: OrderedF64,
        y1: OrderedF64,
        x2: OrderedF64,
        y2: OrderedF64,
    },
    Polygon {
        layer: String,
        points: Vec<(OrderedF64, OrderedF64)>,
    },
    /// An oval pad's spine and width (#384). An odd-micrometre difference
    /// between its sides puts the ends on a half micrometre.
    Path {
        layer: String,
        width: OrderedF64,
        points: Vec<(OrderedF64, OrderedF64)>,
    },
}

impl DsnShapeIdentity {
    /// The shape's keyword, layer and numbers.
    fn parts(&self) -> (&'static str, &str, Vec<OrderedF64>) {
        let flat = |points: &[(OrderedF64, OrderedF64)]| {
            points.iter().flat_map(|&(x, y)| [x, y]).collect::<Vec<_>>()
        };
        match self {
            Self::Circle {
                layer,
                diameter,
                offset: (x, y),
            } => ("circle", layer, vec![*diameter, *x, *y]),
            Self::Rect {
                layer,
                x1,
                y1,
                x2,
                y2,
            } => ("rect", layer, vec![*x1, *y1, *x2, *y2]),
            Self::Polygon { layer, points } => ("polygon", layer, flat(points)),
            Self::Path {
                layer,
                width,
                points,
            } => {
                let mut numbers = flat(points);
                numbers.push(*width);
                ("path", layer, numbers)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct DsnIdentity {
    pub(super) layers: BTreeMap<usize, String>,
    /// Each layer's `(type …)`, by index.
    pub(super) layer_types: BTreeMap<usize, String>,
    components: BTreeMap<String, DsnPlacementIdentity>,
    nets: BTreeMap<String, BTreeSet<String>>,
    classes: BTreeMap<String, DsnClassIdentity>,
    /// The vias of the structure's `(via ...)`, which a session repeats.
    listed_vias: Vec<String>,
    pub(super) padstacks: BTreeMap<String, Vec<DsnShapeIdentity>>,
    /// Every `plane`, sorted: the two exporters need not list them in the
    /// same order.
    pub(super) planes: Vec<DsnPlaneIdentity>,
    /// Every rule-area keep-out, sorted.
    pub(super) keepouts: Vec<DsnKeepoutIdentity>,
    /// Every zone KiCad 11 wrote as a wiring polygon, in place of a `plane`.
    zone_wires: Vec<DsnZoneWire>,
    /// The windows of those polygons: where a rule area keeps the fill out.
    zone_windows: Vec<Outline>,
}

/// `(net, layer, closed outline)` of one `(wire (polygon …))`.
type DsnZoneWire = (String, String, Outline);
type Outline = Vec<(f64, f64)>;

/// `(net, layer, closed outline)` of one DSN `plane`.
type DsnPlaneIdentity = (String, String, Vec<(i64, i64)>);

/// `(kind, layer, closed outline)` of one DSN `keepout`, `wire_keepout`, or `via_keepout`.
type DsnKeepoutIdentity = (RuleAreaKind, String, Vec<(i64, i64)>);

fn dsn_integer_polygon(polygon: &SexpNode, label: &str) -> Result<(String, Vec<(i64, i64)>)> {
    let DsnShapeIdentity::Polygon { layer, points } = dsn_polygon(polygon)? else {
        unreachable!("dsn_polygon returns a polygon");
    };
    let points = points
        .iter()
        .map(|(x, y)| {
            let integer = |value: OrderedF64| {
                let value = value.value();
                (value.fract() == 0.0 && value.abs() < I64_UPPER_EXCLUSIVE)
                    .then_some(value as i64)
                    .with_context(|| format!("{label} coordinate is not a supported integer"))
            };
            Ok((integer(*x)?, integer(*y)?))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((layer, points))
}

pub(super) fn validate_dsn_syntax(source: &str, label: &str) -> Result<()> {
    let normalized = normalize_zone_wires(&normalize_courtyard_outline_polygons(source));
    let cursor = Cursor::new(normalized.as_bytes());
    let mut tokenizer = ListTokenizer::new(BufReader::new(cursor));
    dsn::DsnFile::read_dsn(&mut tokenizer)
        .map_err(|error| anyhow::anyhow!("{label} failed Specctra parser validation: {error}"))?;
    Ok(())
}

/// The parser reads a `wire` only as a path, whereas KiCad 11 writes a copper zone as
/// `(wire (polygon ...) (net ...) (type protect) (window ...))`. For syntax validation,
/// name that polygon a path and blank the windows, keeping line breaks for the parser's
/// line numbers. Last first: blanking a layer name that is not ASCII shortens the text.
fn normalize_zone_wires(source: &str) -> String {
    let mut out = source.to_string();
    for (start, end) in dsn_child_spans(source, "wire").into_iter().rev() {
        let child = &source[start..end];
        if child.starts_with("(polygon ") {
            out.replace_range(start..start + "(polygon ".len(), "(path    ");
        } else if child.starts_with("(window") {
            out.replace_range(start..end, &child.replace(|c| c != '\n', " "));
        }
    }
    out
}

/// `topola_specctra` 0.1.0's `Outline` grammar only accepts `(outline (path ...))`,
/// whereas KiCad writes footprint `fp_rect` courtyards as
/// `(outline (polygon <layer> <width> <coords...>))`. Both carry the same
/// arguments, so rewrite `polygon` to `path   ` (same byte length to keep line
/// and column numbers) in a temporary copy for syntax validation.
pub(super) fn normalize_courtyard_outline_polygons(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_quotes = false;
    while i < bytes.len() {
        if !in_quotes && bytes[i..].starts_with(b"(string_quote \")") {
            out.extend_from_slice(b"(string_quote \")");
            i += b"(string_quote \")".len();
            continue;
        }
        if bytes[i] == b'"' {
            in_quotes = !in_quotes;
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        if in_quotes && bytes[i] == b'\\' && i + 1 < bytes.len() {
            out.push(bytes[i]);
            out.push(bytes[i + 1]);
            i += 2;
            continue;
        }
        if !in_quotes && bytes[i..].starts_with(b"(outline") {
            let mut j = i + b"(outline".len();
            if j < bytes.len() && (bytes[j].is_ascii_whitespace() || bytes[j] == b'(') {
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'(' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if bytes[j..].starts_with(b"polygon") {
                        let after = j + b"polygon".len();
                        if after < bytes.len() && bytes[after].is_ascii_whitespace() {
                            out.extend_from_slice(&bytes[i..j]);
                            out.extend_from_slice(b"path   ");
                            i = after;
                            continue;
                        }
                    }
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).expect("UTF-8 input stays valid UTF-8")
}

/// The identity of one `structure` child that is a rule-area keep-out, or
/// `None` for any other node, including a board cutout.
fn dsn_keepout_identity(node: &SexpNode) -> Result<Option<DsnKeepoutIdentity>> {
    let kind = match node.head() {
        Some("keepout") => RuleAreaKind::Keepout,
        Some("wire_keepout") => RuleAreaKind::WireKeepout,
        Some("via_keepout") => RuleAreaKind::ViaKeepout,
        Some(other @ ("place_keepout" | "bend_keepout" | "elongate_keepout")) => {
            bail!("DSN contains unsupported keep-out kind '{other}'");
        }
        _ => return Ok(None),
    };
    let head = node.head().unwrap_or("keepout");
    let _id = dsn_atom(node, 1, &format!("{head} id"))?;
    let children = node.children().map_or(0, <[SexpNode]>::len);
    let polygon = node
        .get(2)
        .filter(|polygon| polygon.head() == Some("polygon") && children == 3)
        .with_context(|| format!("DSN {head} is not one polygon"))?;
    // KiCad's native DSN exporter encodes internal board cutouts (`Edge.Cuts`
    // holes/circles) as `(keepout "" (polygon signal 0 ...))` with flattened
    // floating-point points rather than rule-area keep-outs on copper layers.
    if kind == RuleAreaKind::Keepout && dsn_atom(polygon, 1, "polygon layer").ok() == Some("signal")
    {
        let _ = dsn_polygon(polygon)?;
        return Ok(None);
    }
    let (layer, points) = dsn_integer_polygon(polygon, &format!("DSN {head}"))?;
    Ok(Some((kind, layer, points)))
}

/// Byte spans of the direct child lists of every DSN `parent` list, in file order.
fn dsn_child_spans(source: &str, parent: &str) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let mut spans = Vec::new();
    // Each open list: its start offset and whether it is a `parent`.
    let mut open: Vec<(usize, bool)> = Vec::new();
    let mut in_quotes = false;
    let mut i = 0;
    while i < bytes.len() {
        if !in_quotes && bytes[i..].starts_with(b"(string_quote \")") {
            i += b"(string_quote \")".len();
            continue;
        }
        match bytes[i] {
            b'"' => in_quotes = !in_quotes,
            b'(' if !in_quotes => {
                let head_end = bytes[i + 1..]
                    .iter()
                    .position(|b| b.is_ascii_whitespace() || *b == b'(' || *b == b')')
                    .map_or(bytes.len(), |end| i + 1 + end);
                open.push((i, &bytes[i + 1..head_end] == parent.as_bytes()));
            }
            b')' if !in_quotes => {
                if let Some((start, _)) = open.pop()
                    && open.last().is_some_and(|(_, is_parent)| *is_parent)
                {
                    spans.push((start, i + 1));
                }
            }
            _ => {}
        }
        i += 1;
    }
    spans
}

/// Removes from KiCad's native DSN the full `keepout` it writes for each
/// fill-only rule area (KiCad 10.0.8 and older; KiCad#25959). Each expected
/// keep-out is removed at most once; returns the DSN and how many were removed.
fn drop_native_fill_only_keepouts(
    native_dsn: String,
    fill_only: &[DsnKeepoutIdentity],
) -> Result<(String, usize)> {
    if fill_only.is_empty() {
        return Ok((native_dsn, 0));
    }
    let mut expected = fill_only.to_vec();
    let mut removals = Vec::new();
    for (start, end) in dsn_child_spans(&native_dsn, "structure") {
        let text = &native_dsn[start..end];
        if !text.starts_with("(keepout") {
            continue;
        }
        let node = parse_dsn_sexp(text).context("parse KiCad native DSN keep-out")?;
        let Some(identity) = dsn_keepout_identity(&node)? else {
            continue;
        };
        if let Some(index) = expected.iter().position(|candidate| *candidate == identity) {
            expected.swap_remove(index);
            // Take the line break and indentation before the node with it.
            let before = &native_dsn[..start];
            let line_start = before
                .rfind('\n')
                .filter(|&newline| before[newline..].trim().is_empty())
                .unwrap_or(start);
            removals.push((line_start, end));
        }
    }
    let dropped = removals.len();
    let mut dsn = native_dsn;
    for (start, end) in removals.into_iter().rev() {
        dsn.replace_range(start..end, "");
    }
    Ok((dsn, dropped))
}

pub(super) fn parse_dsn_sexp(source: &str) -> Result<SexpNode> {
    // Specctra represents the quote delimiter as the bare token
    // `(string_quote ")`. KiCad's S-expression parser correctly treats the
    // opening quote as a string delimiter, so give only this metadata token an
    // escaped representation for structural inspection. The original DSN is
    // retained byte-for-byte and independently validated by Topola's parser.
    let compatible = source.replace("(string_quote \")", "(string_quote \"\\\"\")");
    parse_sexp(&compatible).context("parse normalized Specctra S-expression")
}

pub(super) fn dsn_identity(root: &SexpNode) -> Result<DsnIdentity> {
    if root.head() != Some("pcb") {
        bail!("Specctra export root is not 'pcb'");
    }
    let structure = root.find("structure").context("DSN has no structure")?;
    let listed_vias = structure
        .find("via")
        .and_then(SexpNode::children)
        .into_iter()
        .flatten()
        .skip(1)
        .filter_map(SexpNode::as_str)
        .map(str::to_string)
        .collect();
    let mut layers = BTreeMap::new();
    let mut layer_types = BTreeMap::new();
    for layer in structure.find_all("layer") {
        let name = dsn_atom(layer, 1, "layer name")?.to_string();
        let index = layer
            .find("property")
            .and_then(|property| property.find("index"))
            .and_then(|index| index.get(1))
            .and_then(SexpNode::as_str)
            .context("DSN layer has no index")?
            .parse::<usize>()
            .context("DSN layer index is not an integer")?;
        let kind = layer
            .find("type")
            .and_then(|kind| kind.get(1))
            .and_then(SexpNode::as_str)
            .context("DSN layer has no type")?
            .to_string();
        if layers.insert(index, name).is_some() {
            bail!("DSN repeats a layer index");
        }
        layer_types.insert(index, kind);
    }
    let mut planes = Vec::new();
    for plane in structure.find_all("plane") {
        let net = dsn_atom(plane, 1, "plane net")?.to_string();
        // `(plane <net> (polygon <layer> 0 x y ...))`; a `window` (a cutout) or
        // any other shape is not a plane the export writes.
        let children = plane.children().map_or(0, <[SexpNode]>::len);
        let polygon = plane
            .get(2)
            .filter(|polygon| polygon.head() == Some("polygon") && children == 3)
            .with_context(|| format!("DSN plane on net '{net}' is not one polygon"))?;
        let (layer, points) = dsn_integer_polygon(polygon, "DSN plane")?;
        planes.push((net, layer, points));
    }
    planes.sort();

    let mut keepouts = Vec::new();
    for node in structure.children().unwrap_or(&[]) {
        if let Some(keepout) = dsn_keepout_identity(node)? {
            keepouts.push(keepout);
        }
    }
    keepouts.sort();
    let (zone_wires, zone_windows) = dsn_zone_wires(root)?;

    let library = root.find("library").context("DSN has no library")?;
    let mut image_pins = BTreeMap::<String, BTreeMap<String, DsnPinIdentity>>::new();
    for image in library.find_all("image") {
        let name = dsn_atom(image, 1, "image name")?.to_string();
        let mut pins = BTreeMap::new();
        for pin in image.find_all("pin") {
            let padstack = dsn_atom(pin, 1, "pin padstack")?.to_string();
            // `(pin <padstack> [(rotate <degrees>)] <number> <x> <y>)`
            let (rotation, at) = match pin.get(2) {
                Some(rotate) if rotate.head() == Some("rotate") => {
                    (dsn_number(rotate, 1, "pin rotation")?, 3)
                }
                _ => (0.0, 2),
            };
            let number = dsn_atom(pin, at, "pin number")?.to_string();
            let identity = DsnPinIdentity {
                padstack,
                rotation: OrderedF64::new(rotation)?,
                x: OrderedF64::new(dsn_number(pin, at + 1, "pin x")?)?,
                y: OrderedF64::new(dsn_number(pin, at + 2, "pin y")?)?,
            };
            if pins.insert(number, identity).is_some() {
                bail!("DSN image '{name}' repeats a pin number");
            }
        }
        if image_pins.insert(name.clone(), pins).is_some() {
            bail!("DSN repeats image '{name}'");
        }
    }
    let mut padstacks = BTreeMap::new();
    for padstack in library.find_all("padstack") {
        let name = dsn_atom(padstack, 1, "padstack name")?.to_string();
        let shapes = padstack
            .find_all("shape")
            .into_iter()
            .map(|shape| {
                let geometry = shape.get(1).context("DSN shape has no geometry")?;
                match geometry.head() {
                    Some("circle") => Ok(DsnShapeIdentity::Circle {
                        layer: dsn_atom(geometry, 1, "circle layer")?.to_string(),
                        diameter: OrderedF64::new(dsn_number(geometry, 2, "circle diameter")?)?,
                        // The centre is optional; the Specctra parser has refused any other
                        // number of items already.
                        offset: if geometry.children().map_or(0, <[SexpNode]>::len) > 3 {
                            (
                                OrderedF64::new(dsn_number(geometry, 3, "circle x")?)?,
                                OrderedF64::new(dsn_number(geometry, 4, "circle y")?)?,
                            )
                        } else {
                            (OrderedF64::ZERO, OrderedF64::ZERO)
                        },
                    }),
                    Some("rect") => Ok(DsnShapeIdentity::Rect {
                        layer: dsn_atom(geometry, 1, "rect layer")?.to_string(),
                        x1: OrderedF64::new(dsn_number(geometry, 2, "rect x1")?)?,
                        y1: OrderedF64::new(dsn_number(geometry, 3, "rect y1")?)?,
                        x2: OrderedF64::new(dsn_number(geometry, 4, "rect x2")?)?,
                        y2: OrderedF64::new(dsn_number(geometry, 5, "rect y2")?)?,
                    }),
                    Some("polygon") => dsn_polygon(geometry),
                    Some("path") => dsn_path(geometry),
                    other => bail!("DSN padstack has unsupported shape {other:?}"),
                }
            })
            .collect::<Result<Vec<_>>>()?;
        if shapes.is_empty() || padstacks.insert(name.clone(), shapes).is_some() {
            bail!("DSN contains an empty or duplicate padstack '{name}'");
        }
    }

    let placement = root.find("placement").context("DSN has no placement")?;
    let mut components = BTreeMap::new();
    for component in placement.find_all("component") {
        let image_name = dsn_atom(component, 1, "component image")?.to_string();
        let pins = image_pins
            .get(&image_name)
            .with_context(|| format!("DSN placement uses unknown image '{image_name}'"))?
            .clone();
        for place in component.find_all("place") {
            let reference = dsn_atom(place, 1, "place reference")?.to_string();
            let x = dsn_integer(place, 2, "place x")?;
            let y = dsn_integer(place, 3, "place y")?;
            let side = dsn_atom(place, 4, "place side")?.to_string();
            let rotation = OrderedF64::new(dsn_number(place, 5, "place rotation")?)?;
            let identity = DsnPlacementIdentity {
                image_name: image_name.clone(),
                x,
                y,
                side,
                rotation,
                pins: pins.clone(),
            };
            if components.insert(reference.clone(), identity).is_some() {
                bail!("DSN repeats component '{reference}'");
            }
        }
    }

    let network = root.find("network").context("DSN has no network")?;
    let mut nets = BTreeMap::new();
    for net in network.find_all("net") {
        let name = dsn_atom(net, 1, "net name")?.to_string();
        let pins = net
            .find("pins")
            .context("DSN net has no pins")?
            .children()
            .context("DSN pins is not a list")?
            .iter()
            .skip(1)
            .map(|pin| {
                pin.as_str()
                    .map(str::to_string)
                    .context("DSN pins contains a list")
            })
            .collect::<Result<BTreeSet<_>>>()?;
        if pins.is_empty() || nets.insert(name.clone(), pins).is_some() {
            bail!("DSN contains an empty or duplicate net '{name}'");
        }
    }
    let mut classes = BTreeMap::new();
    for class in network.find_all("class") {
        let name = dsn_atom(class, 1, "class name")?.to_string();
        let children = class.children().context("DSN class is not a list")?;
        let class_nets = children
            .iter()
            .skip(2)
            .take_while(|child| child.as_str().is_some())
            .map(|child| child.as_str().unwrap().to_string())
            .collect::<BTreeSet<_>>();
        let via_name = class
            .find("circuit")
            .and_then(|circuit| circuit.find("use_via"))
            .and_then(|via| via.get(1))
            .and_then(SexpNode::as_str)
            .context("DSN class has no use_via")?
            .to_string();
        // KiCad writes its default class even when every net is in another one.
        if class_nets.is_empty() {
            continue;
        }
        let rule = class.find("rule").context("DSN class has no rule")?;
        let width = rule.find("width").context("DSN class has no width")?;
        let clearance = rule
            .find("clearance")
            .context("DSN class has no clearance")?;
        let width_nm = dsn_resolution_nm(dsn_number(width, 1, "class width")?);
        let clearance_nm = dsn_resolution_nm(dsn_number(clearance, 1, "class clearance")?);
        if !class_nets.iter().all(|net| nets.contains_key(net))
            || classes
                .insert(
                    name.clone(),
                    DsnClassIdentity {
                        nets: class_nets,
                        via_name,
                        width_nm,
                        clearance_nm,
                    },
                )
                .is_some()
        {
            bail!("DSN contains an invalid or duplicate class '{name}'");
        }
    }
    Ok(DsnIdentity {
        layers,
        layer_types,
        components,
        nets,
        classes,
        listed_vias,
        padstacks,
        planes,
        keepouts,
        zone_wires,
        zone_windows,
    })
}

/// The zones KiCad 11 writes as `(wire (polygon <layer> 0 x y ...) (net <net>)
/// (type protect) (window (polygon ...)) ...)`, and the outlines of their windows.
fn dsn_zone_wires(root: &SexpNode) -> Result<(Vec<DsnZoneWire>, Vec<Outline>)> {
    let (mut zones, mut windows) = (Vec::new(), Vec::new());
    let wires = root
        .find("wiring")
        .map_or_else(Vec::new, |wiring| wiring.find_all("wire"));
    for wire in wires {
        let Some(polygon) = wire.find("polygon") else {
            continue;
        };
        let net = wire.find("net").context("DSN zone wire has no net")?;
        let net = dsn_atom(net, 1, "zone wire net")?.to_string();
        let (layer, outline) = dsn_outline(polygon)?;
        zones.push((net, layer, outline));
        for window in wire.find_all("window") {
            let polygon = window
                .find("polygon")
                .context("DSN zone window is not a polygon")?;
            windows.push(dsn_outline(polygon)?.1);
        }
    }
    Ok((zones, windows))
}

/// A polygon's layer and closed outline.
fn dsn_outline(polygon: &SexpNode) -> Result<(String, Outline)> {
    let DsnShapeIdentity::Polygon { layer, points } = dsn_polygon(polygon)? else {
        unreachable!("dsn_polygon returns a polygon");
    };
    let points = points.iter().map(|(x, y)| (x.value(), y.value())).collect();
    Ok((layer, points))
}

/// Whether the native DSN has the board's copper zones and no others: as the same
/// planes, or, from KiCad 11, as wiring polygons on the same nets and layers.
fn zones_match(baseline: &DsnIdentity, native: &DsnIdentity) -> bool {
    if native.zone_wires.is_empty() {
        return baseline.planes == native.planes;
    }
    let mut expected = baseline.planes.iter().collect::<Vec<_>>();
    native.planes.is_empty()
        && native.zone_wires.iter().all(|(net, layer, outline)| {
            let found = expected.iter().position(|(plane_net, plane_layer, plane)| {
                plane_net == net
                    && plane_layer == layer
                    && same_outline(&float_outline(plane), outline)
            });
            found.map(|index| expected.swap_remove(index)).is_some()
        })
        && expected.is_empty()
}

/// A window lets the router treat part of a zone as empty, so each must be the outline
/// of a rule area of the board.
fn refuse_unknown_zone_windows(windows: &[Outline], manifest: &Manifest) -> Result<()> {
    let areas = manifest
        .rule_areas
        .iter()
        .map(|area| {
            let points = area.outline_um.iter().map(|point| (point.x_um, point.y_um));
            float_outline(&closed_outline(&points.collect::<Vec<_>>()))
        })
        .collect::<Vec<_>>();
    if windows
        .iter()
        .any(|window| !areas.iter().any(|area| same_outline(area, window)))
    {
        bail!("native DSN has a copper-zone window that is no rule area of the board");
    }
    Ok(())
}

fn float_outline(points: &[(i64, i64)]) -> Outline {
    points.iter().map(|&(x, y)| (x as f64, y as f64)).collect()
}

/// Whether two closed outlines run along each other within a micrometre, which covers
/// the board model's rounding. KiCad 11 starts a zone at another vertex than the board
/// file does and drops vertices in the middle of a straight edge.
fn same_outline(left: &[(f64, f64)], right: &[(f64, f64)]) -> bool {
    let follows = |path: &[(f64, f64)], other: &[(f64, f64)]| {
        path.windows(2).all(|edge| {
            let middle = (
                f64::midpoint(edge[0].0, edge[1].0),
                f64::midpoint(edge[0].1, edge[1].1),
            );
            [edge[0], middle].into_iter().all(|point| {
                other
                    .windows(2)
                    .any(|side| point_segment_distance(point, side[0], side[1]) <= 1.0)
            })
        })
    };
    follows(left, right) && follows(right, left)
}

fn correlate_layers(
    baseline: &DsnIdentity,
    native: &DsnIdentity,
) -> Result<BTreeMap<String, String>> {
    if baseline.layers.len() != native.layers.len() {
        bail!("native DSN changed the copper-layer count");
    }
    let mappings = baseline
        .layers
        .iter()
        .map(|(index, baseline_name)| {
            let native_name = native
                .layers
                .get(index)
                .with_context(|| format!("native DSN omitted layer index {index}"))?;
            Ok((baseline_name.clone(), native_name.clone()))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    if mappings.iter().any(|(baseline, native)| baseline != native) {
        bail!("native DSN renamed a KiCad copper layer");
    }
    if baseline.layer_types != native.layer_types {
        bail!("native DSN changed a copper layer's signal or power type");
    }
    Ok(mappings)
}

/// For the pads of each repeated pad number, the native DSN's name of each
/// Copperpour pin whose name differs, as full `<reference>-<pin>` names.
/// Copperpour numbers a repeated pad number's `@1`, `@2` by pad UUID, and
/// KiCad's exporter by its in-memory pad order, which the saved board does not
/// record: KiCad sorts the pads when it saves. A pad's position in its image
/// identifies it, so each pad is matched to the one native pin of its number
/// at that position; two pads of one number at one position are refused as
/// ambiguous (#386).
fn correlate_repeated_pins(
    manifest: &Manifest,
    baseline: &DsnIdentity,
    native: &DsnIdentity,
) -> Result<BTreeMap<String, String>> {
    let mut renames = BTreeMap::new();
    for component in &manifest.components {
        let reference = component.reference.as_str();
        let mut by_number = BTreeMap::<&str, Vec<&str>>::new();
        for pin in &component.pads {
            let name = pin
                .dsn_pin
                .strip_prefix(reference)
                .and_then(|name| name.strip_prefix('-'))
                .with_context(|| {
                    format!("manifest pin '{}' is not one of {reference}'s", pin.dsn_pin)
                })?;
            by_number.entry(&pin.pad_number).or_default().push(name);
        }
        by_number.retain(|_, names| names.len() > 1);
        if by_number.is_empty() {
            continue;
        }
        let baseline_pins = component_pins(baseline, reference, "baseline")?;
        let native_pins = component_pins(native, reference, "native")?;
        let position = |pins: &BTreeMap<String, DsnPinIdentity>, name: &str| {
            pins.get(name).map(|pin| (pin.x.value(), pin.y.value()))
        };
        let within = |a: (f64, f64), b: (f64, f64), tolerance: f64| {
            (a.0 - b.0).abs() <= tolerance && (a.1 - b.1).abs() <= tolerance
        };
        for (number, names) in by_number {
            for &name in &names {
                let here = position(baseline_pins, name)
                    .with_context(|| format!("baseline DSN omitted pin {reference}-{name}"))?;
                // Two pads that one native pin could match are not told apart;
                // past this, no native pin matches two pads.
                if names.iter().any(|&other| {
                    other != name
                        && position(baseline_pins, other).is_some_and(|there| {
                            within(here, there, 2.0 * PIN_POSITION_TOLERANCE_UM)
                        })
                }) {
                    bail!(
                        "KiCad native DSN adoption cannot tell {reference}'s pads '{number}' apart: two of them sit at ({}, {}) um",
                        here.0,
                        here.1
                    );
                }
                let at_here = names
                    .iter()
                    .filter(|&&candidate| {
                        position(native_pins, candidate)
                            .is_some_and(|there| within(here, there, PIN_POSITION_TOLERANCE_UM))
                    })
                    .collect::<Vec<_>>();
                let [&native_name] = at_here[..] else {
                    bail!(
                        "native DSN has no single pin '{number}' of {reference} at ({}, {}) um",
                        here.0,
                        here.1
                    );
                };
                if native_name != name {
                    renames.insert(
                        format!("{reference}-{name}"),
                        format!("{reference}-{native_name}"),
                    );
                }
            }
        }
    }
    Ok(renames)
}

fn component_pins<'a>(
    identity: &'a DsnIdentity,
    reference: &str,
    side: &str,
) -> Result<&'a BTreeMap<String, DsnPinIdentity>> {
    identity
        .components
        .get(reference)
        .map(|component| &component.pins)
        .with_context(|| format!("{side} DSN omitted component '{reference}'"))
}

fn correlate_components(
    baseline: &DsnIdentity,
    native: &DsnIdentity,
    pad_models: &BTreeMap<&str, &ManifestPadstack>,
    pin_renames: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    if baseline.components.len() != native.components.len() {
        bail!("native DSN changed the component count");
    }
    let mut padstacks = BTreeMap::new();
    for (reference, baseline_component) in &baseline.components {
        let native_component = native
            .components
            .get(reference)
            .with_context(|| format!("native DSN omitted component '{reference}'"))?;
        if baseline_component.x != native_component.x
            || baseline_component.y != native_component.y
            || baseline_component.side != native_component.side
            || baseline_component.rotation != native_component.rotation
            || baseline_component.pins.keys().collect::<Vec<_>>()
                != native_component.pins.keys().collect::<Vec<_>>()
        {
            bail!("native DSN changed placement or pins for component '{reference}'");
        }
        for (pin, baseline_pin) in &baseline_component.pins {
            // A repeated pad number's pin may carry another name in the native DSN.
            let native_name = pin_renames
                .get(&format!("{reference}-{pin}"))
                .and_then(|renamed| renamed.strip_prefix(reference.as_str()))
                .and_then(|renamed| renamed.strip_prefix('-'))
                .unwrap_or(pin);
            let native_pin = native_component.pins.get(native_name).unwrap();
            if (baseline_pin.x.value() - native_pin.x.value()).abs() > PIN_POSITION_TOLERANCE_UM
                || (baseline_pin.y.value() - native_pin.y.value()).abs() > PIN_POSITION_TOLERANCE_UM
            {
                bail!("native DSN changed pin position for component '{reference}' pin '{pin}'");
            }
            if !same_direction(
                baseline_pin.rotation.value(),
                native_pin.rotation.value(),
                PIN_TURN_TOLERANCE_DEGREES,
            ) {
                bail!("native DSN changed pin rotation for component '{reference}' pin '{pin}'");
            }
            let baseline_shape = baseline
                .padstacks
                .get(&baseline_pin.padstack)
                .with_context(|| {
                    format!("baseline DSN omitted padstack '{}'", baseline_pin.padstack)
                })?;
            let native_shape = native
                .padstacks
                .get(&native_pin.padstack)
                .with_context(|| {
                    format!("native DSN omitted padstack '{}'", native_pin.padstack)
                })?;
            // Each padstack pair is judged once; later pins only need the same pair.
            let already_matched =
                padstacks.get(&baseline_pin.padstack) == Some(&native_pin.padstack);
            if !already_matched
                && !pad_geometry_matches(
                    baseline_shape,
                    native_shape,
                    pad_models.get(baseline_pin.padstack.as_str()).copied(),
                )
            {
                bail!("native DSN changed pad geometry for component '{reference}' pin '{pin}'");
            }
            if padstacks
                .insert(baseline_pin.padstack.clone(), native_pin.padstack.clone())
                .is_some_and(|previous| previous != native_pin.padstack)
            {
                bail!("native DSN maps one pad geometry to inconsistent padstacks");
            }
        }
    }
    Ok(padstacks)
}

/// The importer refuses a manifest that names one padstack twice, after the routing is done. Pads
/// of one copper share KiCad's padstack and, once identical entries are merged, the manifest has
/// it once, the drill being on each pin. Entries that still differ cannot be one native padstack.
pub(super) fn refuse_repeated_padstack_names(padstacks: &[ManifestPadstack]) -> Result<()> {
    let mut names = BTreeSet::new();
    for padstack in padstacks {
        if !names.insert(padstack.name.as_str()) {
            bail!(
                "KiCad native DSN gives one padstack '{}' to pads that the Rust export keeps apart",
                padstack.name
            );
        }
    }
    Ok(())
}

/// A rounded rectangle is judged against its pad. A custom pad's copper comes
/// from primitives the board model does not draw, so it needs one polygon on
/// each of the pad's layers (#1465). Every other shape must be the board's.
fn pad_geometry_matches(
    baseline: &[DsnShapeIdentity],
    native: &[DsnShapeIdentity],
    model: Option<&ManifestPadstack>,
) -> bool {
    match model {
        Some(model) if model.shape == PadShape::Custom => native
            .iter()
            .map(|shape| match shape {
                DsnShapeIdentity::Polygon { layer, .. } => Some(layer),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .is_some_and(|layers| layers.into_iter().eq(&model.layers)),
        Some(model) => polygons_trace_roundrect(native, model),
        None => shapes_match(baseline, native),
    }
}

/// Whether KiCad's text of each shape is the board's, in order.
fn shapes_match(board: &[DsnShapeIdentity], native: &[DsnShapeIdentity]) -> bool {
    board.len() == native.len()
        && board
            .iter()
            .zip(native)
            .all(|(board, native)| shape_matches(board, native))
}

/// Whether KiCad's text of a shape is the board's shape.
fn shape_matches(board: &DsnShapeIdentity, native: &DsnShapeIdentity) -> bool {
    let (board_kind, board_layer, board_numbers) = board.parts();
    let (native_kind, native_layer, native_numbers) = native.parts();
    board_kind == native_kind
        && board_layer == native_layer
        && board_numbers.len() == native_numbers.len()
        && board_numbers
            .iter()
            .zip(&native_numbers)
            .all(|(board, native)| kicad_prints(board.value(), native.value()))
}

/// Whether KiCad prints `board` as `native`: KiCad 11 with every digit, KiCad 10 with six
/// figures, a tie going either way.
pub(super) fn kicad_prints(board: f64, native: f64) -> bool {
    // Float noise, a thousandth of KiCad's nanometre.
    const NOISE_UM: f64 = 1e-6;
    let off = (board - native).abs();
    let sixth_figure = 10_f64.powf(board.abs().log10().floor() - 5.0);
    off <= NOISE_UM || (native == kicad_text(native) && off <= sixth_figure / 2.0 + NOISE_UM)
}

fn validate_native_nets(
    baseline: &DsnIdentity,
    native: &DsnIdentity,
    pin_renames: &BTreeMap<String, String>,
) -> Result<()> {
    let renamed = baseline
        .nets
        .iter()
        .map(|(net, pins)| {
            let pins = pins
                .iter()
                .map(|pin| pin_renames.get(pin).unwrap_or(pin).clone())
                .collect::<BTreeSet<_>>();
            (net.clone(), pins)
        })
        .collect::<BTreeMap<_, _>>();
    if renamed != native.nets {
        bail!("native DSN changed net or pin membership");
    }
    Ok(())
}

/// The native class of each net, and the native padstack of each baseline via.
/// The baseline has one class per set of rules, while KiCad writes one per
/// netclass, so several native classes may share a baseline class's rules (#1880).
fn correlate_classes(
    baseline: &DsnIdentity,
    native: &DsnIdentity,
) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>)> {
    let mut native_classes = BTreeMap::new();
    for (name, class) in &native.classes {
        // KiCad keeps the user's net class names, and routing would leave out the nets of
        // one named so (#1939).
        if super::names_unrouted_class(name) {
            bail!(
                "native DSN class '{name}' has a name Copperpour reserves for nets left out of \
                 routing; rename that net class"
            );
        }
        for net in &class.nets {
            if native_classes.insert(net, (name, class)).is_some() {
                bail!("native DSN puts net '{net}' in two classes");
            }
        }
    }
    let mut net_classes = BTreeMap::new();
    let mut via_names = BTreeMap::new();
    for baseline_class in baseline.classes.values() {
        let baseline_via = baseline
            .padstacks
            .get(&baseline_class.via_name)
            .with_context(|| format!("baseline DSN omitted via '{}'", baseline_class.via_name))?;
        for net in &baseline_class.nets {
            let (native_name, native_class) = native_classes
                .get(net)
                .with_context(|| format!("native DSN has no class for net '{net}'"))?;
            if baseline_class.width_nm != native_class.width_nm
                || baseline_class.clearance_nm != native_class.clearance_nm
            {
                bail!(
                    "native DSN changed width or clearance for class '{native_name}' of net '{net}'"
                );
            }
            let native_via = native
                .padstacks
                .get(&native_class.via_name)
                .with_context(|| format!("native DSN omitted via '{}'", native_class.via_name))?;
            if !shapes_match(baseline_via, native_via) {
                bail!("native DSN changed via geometry for class '{native_name}' of net '{net}'");
            }
            if via_names
                .insert(
                    baseline_class.via_name.clone(),
                    native_class.via_name.clone(),
                )
                .is_some_and(|previous| previous != native_class.via_name)
            {
                bail!("native DSN maps one via rule to inconsistent padstacks");
            }
            net_classes.insert(net.clone(), (*native_name).clone());
        }
    }
    Ok((net_classes, via_names))
}

/// The listed vias that no net's class uses. KiCad lists its Default class's via even when
/// every net is in another class, and a locked via's own size. Freerouting repeats every
/// listed via in its session, so the import has to know it (#1918).
fn unused_vias(baseline: &DsnIdentity, native: &DsnIdentity) -> Result<Vec<ManifestPadstack>> {
    let mut vias = BTreeMap::new();
    for name in &native.listed_vias {
        if native.classes.values().any(|used| used.via_name == *name) {
            continue;
        }
        let shapes = native
            .padstacks
            .get(name)
            .with_context(|| format!("native DSN omitted via '{name}'"))?;
        let (diameter, diameter_nm) = match shapes.first() {
            Some(DsnShapeIdentity::Circle { diameter, .. })
                if diameter.value() > 0.0 && diameter.value() * NM_PER_UM < I64_UPPER_EXCLUSIVE =>
            {
                (*diameter, (diameter.value() * NM_PER_UM).round() as i64)
            }
            _ => bail!("native DSN via '{name}' is not a round through via"),
        };
        let round_through = baseline
            .layers
            .values()
            .map(|layer| DsnShapeIdentity::Circle {
                layer: layer.clone(),
                diameter,
                offset: (OrderedF64::ZERO, OrderedF64::ZERO),
            })
            .collect::<Vec<_>>();
        if *shapes != round_through {
            bail!("native DSN via '{name}' is not a round through via");
        }
        vias.insert(
            name,
            ManifestPadstack {
                name: name.clone(),
                purpose: UNUSED_VIA.to_string(),
                shape: PadShape::Circle,
                layers: baseline.layers.values().cloned().collect(),
                size_x_um: rounded_um(diameter_nm),
                size_y_um: rounded_um(diameter_nm),
                corner_radius_um: None,
                offset_x_nm: None,
                offset_y_nm: None,
                drill_um: None,
                size_nm: Some(diameter_nm),
                drill_nm: None,
            },
        );
    }
    Ok(vias.into_values().collect())
}

fn dsn_polygon(geometry: &SexpNode) -> Result<DsnShapeIdentity> {
    let layer = dsn_atom(geometry, 1, "polygon layer")?.to_string();
    if dsn_number(geometry, 2, "polygon aperture width")? != 0.0 {
        bail!("DSN pad polygon has a non-zero aperture width");
    }
    let count = geometry.children().map_or(0, <[SexpNode]>::len);
    if count <= 3 {
        bail!("DSN pad polygon has no coordinates");
    }
    if !(count - 3).is_multiple_of(2) {
        bail!("DSN pad polygon has an odd number of coordinates");
    }
    let points = (3..count)
        .step_by(2)
        .map(|index| {
            Ok((
                OrderedF64::new(dsn_number(geometry, index, "polygon x")?)?,
                OrderedF64::new(dsn_number(geometry, index + 1, "polygon y")?)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    if points.len() < 4 || points.first() != points.last() {
        bail!("DSN pad polygon is not a closed outline");
    }
    Ok(DsnShapeIdentity::Polygon { layer, points })
}

/// An oval pad's `path`: a positive width and the spine's two ends.
fn dsn_path(geometry: &SexpNode) -> Result<DsnShapeIdentity> {
    let layer = dsn_atom(geometry, 1, "path layer")?.to_string();
    let width = dsn_number(geometry, 2, "path width")?;
    if width <= 0.0 {
        bail!("DSN pad path on '{layer}' has no width");
    }
    let count = geometry.children().map_or(0, <[SexpNode]>::len);
    if count != 7 {
        bail!("DSN pad path on '{layer}' is not one segment");
    }
    let points = (3..count)
        .step_by(2)
        .map(|index| {
            Ok((
                OrderedF64::new(dsn_number(geometry, index, "path x")?)?,
                OrderedF64::new(dsn_number(geometry, index + 1, "path y")?)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(DsnShapeIdentity::Path {
        layer,
        width: OrderedF64::new(width)?,
        points,
    })
}

/// Arc error KiCad allows by default (`max_error`, 0.005 mm). KiCad keeps its
/// polygon within this of the arc on the inside.
const KICAD_DEFAULT_MAX_ERROR_UM: f64 = 5.0;

/// Whether `shapes` draw the rounded rectangle `model` describes on each of its
/// layers. The two exporters approximate the corners differently, so a polygon
/// is judged against the pad, not against the other exporter's vertices.
pub(super) fn polygons_trace_roundrect(
    shapes: &[DsnShapeIdentity],
    model: &ManifestPadstack,
) -> bool {
    let Some(radius_um) = model.corner_radius_um else {
        return false;
    };
    let offset = (
        model.offset_x_nm.unwrap_or(0) as f64 / 1_000.0,
        model.offset_y_nm.unwrap_or(0) as f64 / 1_000.0,
    );
    shapes.len() == model.layers.len()
        && shapes.iter().zip(&model.layers).all(|(shape, layer)| {
            matches!(shape, DsnShapeIdentity::Polygon { layer: shape_layer, points }
                if shape_layer == layer
                    && polygon_traces_roundrect(points, offset, model.size_x_um, model.size_y_um, radius_um))
        })
}

fn polygon_traces_roundrect(
    points: &[(OrderedF64, OrderedF64)],
    (offset_x, offset_y): (f64, f64),
    size_x_um: i64,
    size_y_um: i64,
    radius_um: i64,
) -> bool {
    let radius = radius_um as f64;
    let (half_x, half_y) = (size_x_um as f64 / 2.0, size_y_um as f64 / 2.0);
    // KiCad 10 grows the radius by r * (1 - cos(pi / 36)) and puts its vertices on
    // that larger arc, so its outline stands up to that far outside the pad.
    // Its chords sag inside by up to the arc error. KiCad 11 keeps the pad's size: its
    // vertices stand outside by up to the arc error and its edges touch the arc, except
    // the edge KiCad cuts short where a corner meets a side. The extra 1 um covers
    // `corner_radius_um` and the pad size being rounded to the micrometre.
    let grown = radius * (1.0 - (std::f64::consts::PI / 36.0).cos()) + 1.0;
    let error = KICAD_DEFAULT_MAX_ERROR_UM + 1.0;
    // Signed distance from the rounded rectangle's outline, positive outside.
    let distance = |x: f64, y: f64| {
        let qx = x.abs() - (half_x - radius);
        let qy = y.abs() - (half_y - radius);
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
    };
    let on_side = |x: f64, y: f64| (x.abs() - half_x).max(y.abs() - half_y).abs() <= 0.3;
    let (mut low_x, mut high_x, mut low_y, mut high_y) = (
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    );
    let (mut kicad_10, mut kicad_11) = (true, true);
    for edge in points.windows(2) {
        let (start_x, start_y) = (edge[0].0.value() - offset_x, edge[0].1.value() - offset_y);
        let (end_x, end_y) = (edge[1].0.value() - offset_x, edge[1].1.value() - offset_y);
        let vertex = distance(start_x, start_y);
        let middle = distance(f64::midpoint(start_x, end_x), f64::midpoint(start_y, end_y));
        if vertex.min(middle) < -error {
            return false;
        }
        kicad_10 &= vertex.max(middle) <= grown;
        kicad_11 &= vertex <= error
            && middle >= -1.0
            && (middle <= 1.0 || on_side(start_x, start_y) || on_side(end_x, end_y));
        (low_x, high_x) = (low_x.min(start_x), high_x.max(start_x));
        (low_y, high_y) = (low_y.min(start_y), high_y.max(start_y));
    }
    // Each side reaches the pad's edge: never more than rounding short of it.
    (kicad_10 || kicad_11)
        && [
            -half_x - low_x,
            high_x - half_x,
            -half_y - low_y,
            high_y - half_y,
        ]
        .iter()
        .all(|reach| (-1.0..=grown).contains(reach))
}

fn dsn_atom<'a>(node: &'a SexpNode, index: usize, label: &str) -> Result<&'a str> {
    node.get(index)
        .and_then(SexpNode::as_str)
        .with_context(|| format!("DSN is missing {label}"))
}

fn dsn_number(node: &SexpNode, index: usize, label: &str) -> Result<f64> {
    let value = dsn_atom(node, index, label)?
        .parse::<f64>()
        .with_context(|| format!("DSN {label} is not numeric"))?;
    if !value.is_finite() {
        bail!("DSN {label} is not finite");
    }
    Ok(value)
}

fn dsn_integer(node: &SexpNode, index: usize, label: &str) -> Result<i64> {
    let value = dsn_number(node, index, label)?;
    if value.fract() != 0.0 || value < i64::MIN as f64 || value > i64::MAX as f64 {
        bail!("DSN {label} is not a supported integer");
    }
    Ok(value as i64)
}
