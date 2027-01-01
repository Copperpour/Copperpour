//! Which nets a routed session leaves open, from its DSN and SES alone.

use super::*;
use crate::specctra_ses::{parse_resolution, point_in_or_on_polygon};
use copperpour_sexp::geometry::{rotate_about, segment_distance};

/// What [`open_nets`] found, each list in name order.
#[derive(Debug, Default, PartialEq)]
pub struct OpenNets {
    /// Nets whose copper is in separate parts, whatever their zones fill.
    pub open: Vec<String>,
    /// Nets the two files do not settle, and why.
    pub undecided: Vec<(String, String)>,
}

const ZONE_FILL: &str = "joined only through its copper zones, whose fill is in neither the DSN \
     nor the SES: import the SES, refill the zones and run DRC";

/// Copper on one layer, in DSN micrometres: `points` drawn with a round pen of
/// `radius`, or the closed outline of a filled area.
struct Shape {
    layer: String,
    points: Vec<(f64, f64)>,
    radius: f64,
    filled: bool,
    /// The box around it, as its least and greatest corner.
    bounds: [(f64, f64); 2],
}

impl Shape {
    fn new(layer: &str, points: Vec<(f64, f64)>, radius: f64, filled: bool) -> Self {
        // A hair wider, so that rounding never parts the boxes of shapes that touch.
        let grow = radius + 1e-6;
        let mut bounds = [(f64::MAX, f64::MAX), (f64::MIN, f64::MIN)];
        for &(x, y) in &points {
            let [least, greatest] = bounds;
            bounds = [
                (least.0.min(x - grow), least.1.min(y - grow)),
                (greatest.0.max(x + grow), greatest.1.max(y + grow)),
            ];
        }
        Self {
            layer: layer.to_string(),
            points,
            radius,
            filled,
            bounds,
        }
    }
}

/// One pad, wire, via or zone: its shapes are joined.
type Copper = Vec<Shape>;

/// The nets of `dsn` that still have open connections with the routing of `ses`,
/// leaving out those in `ignored_classes`, which the router was told not to route.
///
/// As KiCad does, copper of a net is joined where its shapes meet on a layer.
/// A zone's outline is not its fill, so a net that needs one is undecided.
pub fn open_nets(dsn: &str, ses: &str, ignored_classes: &[String]) -> Result<OpenNets> {
    let root = parse_dsn_sexp(dsn)?;
    let board = dsn_identity(&root)?;
    let session = parse_sexp(ses).context("parse Specctra SES")?;
    let routes = session.find("routes").context("SES has no routes")?;
    let resolution = parse_resolution(routes.find("resolution").context("SES has no resolution")?)?;
    let network = routes
        .find("network_out")
        .context("SES has no network_out")?;

    // Freerouting leaves `fix` wiring out of its session and writes there what
    // became of all other wiring (`SesWriter.java:325-327` at v2.6.0).
    let mut routing = BTreeMap::<&str, Vec<(&SexpNode, f64)>>::new();
    for item in root
        .find("wiring")
        .and_then(SexpNode::children)
        .unwrap_or(&[])
    {
        if item.find_str("type") == Some("fix")
            && let Some(net) = item.find_str("net")
        {
            routing.entry(net).or_default().push((item, 1.0));
        }
    }
    for net in network.find_all("net") {
        let items = net.children().unwrap_or(&[]).iter().skip(2);
        routing
            .entry(dsn_atom(net, 1, "session net name")?)
            .or_default()
            .extend(items.map(|item| (item, resolution)));
    }

    let pins = board
        .components
        .iter()
        .flat_map(|(reference, place)| {
            let named = move |(pin, at)| (format!("{reference}-{pin}"), (place, at));
            place.pins.iter().map(named)
        })
        .collect::<BTreeMap<_, _>>();
    let ignored_names = joined_names(&board, ignored_classes);
    let ignored = board
        .classes
        .iter()
        .filter(|(class, _)| ignored_names.iter().any(|name| is_named(class, name)))
        .flat_map(|(_, class)| &class.nets)
        .collect::<BTreeSet<_>>();

    let mut found = OpenNets::default();
    for (net, net_pins) in &board.nets {
        if ignored.contains(net) {
            continue;
        }
        let pads = net_pins.iter().map(|pin| {
            let &(place, at) = pins
                .get(pin)
                .with_context(|| format!("the DSN places no pin '{pin}'"))?;
            board.pad(place, at)
        });
        let routed = routing.get(net.as_str()).into_iter().flatten();
        let copper = pads
            .chain(routed.filter_map(|(item, scale)| board.routed(item, *scale).transpose()))
            .collect::<Result<Vec<_>>>();
        match copper {
            Err(reason) => found.undecided.push((net.clone(), format!("{reason:#}"))),
            Ok(copper) if parts(&copper, &[]) < 2 => {}
            Ok(copper) if parts(&copper, &board.zones(net)) < 2 => {
                found.undecided.push((net.clone(), ZONE_FILL.to_string()));
            }
            Ok(_) => found.open.push(net.clone()),
        }
    }
    Ok(found)
}

/// The `listed` classes as Freerouting reads them: a name of no class is joined
/// with the names after it until they name a composite class, such as `A,B`
/// (`RouterSettings.java:635-664` at v2.6.0).
fn joined_names(board: &DsnIdentity, listed: &[String]) -> Vec<String> {
    let names = listed.iter().map(|name| name.trim());
    let names = names.filter(|name| !name.is_empty()).collect::<Vec<_>>();
    let mut found = Vec::new();
    let mut next = 0;
    while next < names.len() {
        let joined = (next..names.len())
            .map(|last| (last, names[next..=last].join(",")))
            .find(|(_, name)| board.classes.keys().any(|class| is_named(class, name)));
        if let Some((last, name)) = joined {
            next = last;
            found.push(name);
        }
        next += 1;
    }
    found
}

/// Whether Freerouting takes `name` for `class`: in any case, and KiCad's
/// default class by its KiCad name too (`RouterSettings.java:671-681`).
fn is_named(class: &str, name: &str) -> bool {
    let (class, name) = (class.to_lowercase(), name.to_lowercase());
    name == class || (name == "default" && class == "kicad_default")
}

impl DsnIdentity {
    /// A pad's copper as Freerouting places it (`PlacementTransform.java`): on the
    /// back the image is mirrored about its Y axis and its layers are reversed.
    fn pad(&self, place: &DsnPlacementIdentity, pin: &DsnPinIdentity) -> Result<Copper> {
        let back = place.side == "back";
        let point = |(x, y)| {
            // `rotate_about` turns clockwise where Y points up, as it does in a DSN.
            let (x, y) = rotate_about(x, y, pin.x.value(), pin.y.value(), -pin.rotation.value());
            let x = if back { -x } else { x };
            let at = (place.x as f64, place.y as f64);
            rotate_about(x, y, at.0, at.1, -place.rotation.value())
        };
        let mut copper = self.padstack(&pin.padstack, point)?;
        if back {
            for shape in &mut copper {
                let mirrored = self.layers.values().zip(self.layers.values().rev());
                shape.layer = mirrored
                    .into_iter()
                    .find_map(|(layer, other)| (*layer == shape.layer).then(|| other.clone()))
                    .with_context(|| format!("the DSN has no layer '{}'", shape.layer))?;
            }
        }
        Ok(copper)
    }

    fn padstack(&self, name: &str, place: impl Fn((f64, f64)) -> (f64, f64)) -> Result<Copper> {
        let shapes = self
            .padstacks
            .get(name)
            .with_context(|| format!("the DSN has no padstack '{name}'"))?;
        let float = |points: &[(OrderedF64, OrderedF64)]| {
            let values = points.iter().map(|(x, y)| (x.value(), y.value()));
            values.collect::<Vec<_>>()
        };
        let shape = |shape: &DsnShapeIdentity| {
            let (layer, points, radius, filled) = match shape {
                DsnShapeIdentity::Circle {
                    layer,
                    diameter,
                    offset,
                } => (layer, float(&[*offset; 2]), diameter.value() / 2.0, false),
                DsnShapeIdentity::Rect {
                    layer,
                    x1,
                    y1,
                    x2,
                    y2,
                } => {
                    let corners = [(*x1, *y1), (*x2, *y1), (*x2, *y2), (*x1, *y2), (*x1, *y1)];
                    (layer, float(&corners), 0.0, true)
                }
                DsnShapeIdentity::Polygon { layer, points } => (layer, float(points), 0.0, true),
                DsnShapeIdentity::Path {
                    layer,
                    width,
                    points,
                } => (layer, float(points), width.value() / 2.0, false),
            };
            let points = points.into_iter().map(&place).collect();
            Shape::new(layer, points, radius, filled)
        };
        Ok(shapes.iter().map(shape).collect())
    }

    /// The copper of a wire or via with `scale` units to the micrometre. None for
    /// a wire that is a polygon: Freerouting writes each zone back as one.
    fn routed(&self, item: &SexpNode, scale: f64) -> Result<Option<Copper>> {
        if item.head() == Some("via") {
            let x = dsn_number(item, 2, "via x")? / scale;
            let y = dsn_number(item, 3, "via y")? / scale;
            let name = dsn_atom(item, 1, "via padstack")?;
            return self
                .padstack(name, |offset| (x + offset.0, y + offset.1))
                .map(Some);
        }
        if item.find("polygon").is_some() {
            return Ok(None);
        }
        let path = item
            .find("path")
            .context("its routing has a wire that is not a path")?;
        let coordinates = (3..path.children().map_or(0, <[SexpNode]>::len))
            .map(|index| Ok(dsn_number(path, index, "wire coordinate")? / scale))
            .collect::<Result<Vec<_>>>()?;
        let points = coordinates.as_chunks().0.iter().map(|&[x, y]| (x, y));
        let radius = dsn_number(path, 2, "wire width")? / scale / 2.0;
        let layer = dsn_atom(path, 1, "wire layer")?;
        Ok(Some(vec![Shape::new(
            layer,
            points.collect(),
            radius,
            false,
        )]))
    }

    fn zones(&self, net: &str) -> Vec<Copper> {
        let planes = self
            .planes
            .iter()
            .map(|(name, layer, outline)| (name, layer, float_outline(outline)));
        let wires = self
            .zone_wires
            .iter()
            .map(|(name, layer, outline)| (name, layer, outline.clone()));
        planes
            .chain(wires)
            .filter(|(name, ..)| *name == net)
            .map(|(_, layer, points)| vec![Shape::new(layer, points, 0.0, true)])
            .collect()
    }
}

/// How many separate parts `copper` is in, once `zones` join what they touch.
fn parts(copper: &[Copper], zones: &[Copper]) -> usize {
    let all = copper.iter().chain(zones).collect::<Vec<_>>();
    let mut part = (0..all.len()).collect::<Vec<_>>();
    for (index, item) in all.iter().enumerate() {
        for other in 0..index {
            let (kept, joined) = (part[other], part[index]);
            if kept != joined
                && all[other]
                    .iter()
                    .any(|a| item.iter().any(|b| shapes_meet(a, b)))
            {
                for part in part.iter_mut().filter(|part| **part == joined) {
                    *part = kept;
                }
            }
        }
    }
    part[..copper.len()].iter().collect::<BTreeSet<_>>().len()
}

fn shapes_meet(a: &Shape, b: &Shape) -> bool {
    let within = |area: &Shape, other: &Shape| {
        let start = other.points.first();
        area.filled && start.is_some_and(|&point| point_in_or_on_polygon(point, &area.points))
    };
    let ([a_least, a_greatest], [b_least, b_greatest]) = (a.bounds, b.bounds);
    a.layer == b.layer
        && a_least.0 <= b_greatest.0
        && b_least.0 <= a_greatest.0
        && a_least.1 <= b_greatest.1
        && b_least.1 <= a_greatest.1
        && (within(a, b)
            || within(b, a)
            || a.points.windows(2).any(|p| {
                b.points
                    .windows(2)
                    .any(|q| segment_distance(p[0], p[1], q[0], q[1]) <= a.radius + b.radius)
            }))
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            include_str!(concat!(
                "../../../../copperpour-core/tests/fixtures/specctra_",
                $name
            ))
        };
    }

    const BOTH_SIDES: &str = fixture!("same_footprint_both_sides.native-kicad-10.dsn");
    const BOTH_SIDES_SES: &str =
        fixture!("same_footprint_both_sides.native-kicad-10.freerouting-2.6.0.ses");
    const LOCKED: &str = fixture!("two_resistors_locked.native-kicad-10.dsn");
    const LOCKED_SES: &str = fixture!("two_resistors_locked.freerouting-2.3.0.ses");

    fn names(nets: &[&str]) -> Vec<String> {
        nets.iter().map(|net| net.to_string()).collect()
    }

    fn open(nets: &[&str]) -> OpenNets {
        OpenNets {
            open: names(nets),
            undecided: Vec::new(),
        }
    }

    /// KiCad's DRC finds no unconnected item once this session is imported. With
    /// one wire missing, on the front, or on the back at a pad of the flipped
    /// `U2`, only that wire's net is open.
    #[test]
    fn a_net_is_open_while_its_copper_is_in_parts() {
        let found = open_nets(BOTH_SIDES, BOTH_SIDES_SES, &[]).unwrap();
        assert_eq!(found, OpenNets::default());
        for wire in [
            "1105000 -500000\n            1105000 -505517",
            "1230400 -577200\n            1230400 -568113",
        ] {
            let short = BOTH_SIDES_SES.replace(wire, "900000 -900000 900000 -900001");
            assert_ne!(short, BOTH_SIDES_SES, "{wire}");
            let found = open_nets(BOTH_SIDES, &short, &[]).unwrap();
            assert_eq!(found, open(&["VCC"]), "{wire}");
        }
    }

    /// The tracks meet the pads of parts and pins at any turn. The microphones'
    /// ground rings are unrouted in the second session.
    #[test]
    fn turned_pads_are_where_their_tracks_end() {
        let offsets = fixture!("pad_offsets.native-kicad-10.dsn");
        let offsets_ses = fixture!("pad_offsets.native-kicad-10.freerouting-2.6.0.ses");
        let found = open_nets(offsets, offsets_ses, &[]).unwrap();
        assert_eq!(found, OpenNets::default());
        let custom = fixture!("custom_pads.native-kicad-10.dsn");
        let custom_ses = fixture!("custom_pads.native-kicad-10.freerouting-2.6.0.ses");
        let found = open_nets(custom, custom_ses, &[]).unwrap();
        assert_eq!(found, open(&["GND"]));

        // A track to the far end of J3's pad 3, an oval turned by 45 degrees about
        // (104000, -40000) with its own centre beside that point.
        let board = dsn_identity(&parse_dsn_sexp(offsets).unwrap()).unwrap();
        let place = &board.components["J3"];
        let pad = board.pad(place, &place.pins["3"]).unwrap();
        let end = shape(&[(103_326.0, -40_816.0); 2], false);
        assert_eq!(parts(&[pad, vec![end]], &[]), 1);
    }

    fn shape(points: &[(f64, f64)], filled: bool) -> Shape {
        Shape::new("F.Cu", points.to_vec(), 0.0, filled)
    }

    /// Copper inside a pad touches it without meeting its edge; copper inside the
    /// bend of a track does not touch the track, nor does copper beside a slanted
    /// edge touch the area.
    #[test]
    fn only_a_filled_area_joins_what_lies_inside_it() {
        let bend = [(0.0, 0.0), (9.0, 0.0), (9.0, 9.0), (0.0, 9.0), (0.0, 1.0)];
        let inside = || vec![shape(&[(4.0, 4.0), (5.0, 4.0)], false)];
        for (filled, expected) in [(true, 1), (false, 2)] {
            let around = || vec![shape(&bend, filled)];
            assert_eq!(parts(&[around(), inside()], &[]), expected);
            assert_eq!(parts(&[inside(), around()], &[]), expected);
        }
        let triangle = vec![shape(&[(0.0, 0.0), (9.0, 0.0), (0.0, 9.0)], true)];
        let beside = vec![shape(&[(7.0, 7.0), (8.0, 7.0)], false)];
        assert_eq!(parts(&[triangle, beside], &[]), 2);
    }

    /// Freerouting leaves `fix` wiring out of its session, so the DSN's joins
    /// `GND`. Wiring of any other type is in the session as the router left it.
    #[test]
    fn only_the_fixed_wiring_of_the_dsn_counts() {
        let found = open_nets(LOCKED, LOCKED_SES, &[]).unwrap();
        assert_eq!(found, OpenNets::default());
        let ripped_up = LOCKED.replace("(type fix)", "(type route)");
        let found = open_nets(&ripped_up, LOCKED_SES, &[]).unwrap();
        assert_eq!(found, open(&["GND"]));
    }

    /// Freerouting reads `Default` as KiCad's `kicad_default`, in any case.
    #[test]
    fn nets_of_an_ignored_class_are_left_out() {
        let ripped_up = LOCKED.replace("(type fix)", "(type route)");
        for class in ["KiCad_Default", "default"] {
            let found = open_nets(&ripped_up, LOCKED_SES, &names(&[class])).unwrap();
            assert_eq!(found, OpenNets::default(), "{class}");
        }
        let found = open_nets(&ripped_up, LOCKED_SES, &names(&["Power"])).unwrap();
        assert_eq!(found, open(&["GND"]));
        let power = ripped_up.replace("kicad_default", "Power");
        let found = open_nets(&power, LOCKED_SES, &names(&["default"])).unwrap();
        assert_eq!(found, open(&["GND"]));
        // A composite class, whole or split at its comma.
        let composite = ripped_up.replace("kicad_default", "\"É,B\"");
        for (listed, left_out) in [
            (&["É,B"][..], true),
            (&["none", " é ", "", "b"], true),
            (&["É", "none", "B"], false),
        ] {
            let found = open_nets(&composite, LOCKED_SES, &names(listed)).unwrap();
            assert_eq!(found == OpenNets::default(), left_out, "{listed:?}");
        }
    }

    /// Both nets are complete only through their inner zones, a `plane` from
    /// KiCad 10 and a wiring polygon from KiCad 11; a pad no zone reaches is
    /// open whatever they fill.
    #[test]
    fn a_net_that_needs_a_zone_fill_is_undecided() {
        let kicad_10 = fixture!("zones.native-kicad-10.dsn");
        let ses_10 = fixture!("zones.native-kicad-10.freerouting-2.3.0.ses");
        let kicad_11 = fixture!("zones.native-kicad-11.dsn");
        let ses_11 = fixture!("zones.native-kicad-11.freerouting-2.6.0.ses");
        let needs_fill = |net: &str| (net.to_string(), ZONE_FILL.to_string());
        for (dsn, ses) in [(kicad_10, ses_10), (kicad_11, ses_11)] {
            let found = open_nets(dsn, ses, &[]).unwrap();
            assert_eq!(found.open, names(&[]));
            assert_eq!(found.undecided, [needs_fill("GND"), needs_fill("VCC")]);
        }
        let off_zone = ses_10.replace("300_um\" 995000 -507720", "300_um\" 995000 -907720");
        assert_ne!(off_zone, ses_10);
        let found = open_nets(kicad_10, &off_zone, &[]).unwrap();
        assert_eq!(found.open, names(&["VCC"]));
        assert_eq!(found.undecided, [needs_fill("GND")]);
    }

    /// Only the net whose wire cannot be read is undecided.
    #[test]
    fn a_wire_that_cannot_be_read_leaves_its_net_undecided() {
        let arc = LOCKED_SES.replacen("(path F.Cu 2000", "(qarc F.Cu 2000", 1);
        let found = open_nets(LOCKED, &arc, &[]).unwrap();
        assert_eq!(found.open, names(&[]));
        let reason = "its routing has a wire that is not a path";
        assert_eq!(found.undecided, [("VCC".into(), reason.into())]);
    }
}
