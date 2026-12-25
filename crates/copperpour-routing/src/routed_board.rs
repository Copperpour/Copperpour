//! What a board routed elsewhere adds to the board KiCad holds.
//!
//! A router outside Copperpour, a script or another program, hands back a
//! whole `.kicad_pcb`. This compares that file with KiCad's text of the board
//! and says what copper it adds, and why it cannot be taken as an addition:
//! copper of the board it lacks, a part, zone or outline that is not where the
//! board has it, or copper `apply_copper` cannot create. It reads both boards
//! as items, in whole nanometres as KiCad stores them, never as text: KiCad's
//! own text of an open board is not byte for byte the file it was read from.
//!
//! UUIDs, a track's direction, locks, zone fills and everything that is not
//! copper, a hole, a zone or the board's outline are left out of the
//! comparison. Two items with the same net and geometry are one.

use copperpour_sexp::net::{net_id, net_name};
use copperpour_sexp::{SexpNode, parse_sexp};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A point in nanometres.
pub type Point = (i64, i64);

/// A straight track, its ends in the order the file has them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Track {
    pub start: Point,
    pub end: Point,
    pub width: i64,
    pub layer: String,
    pub net: String,
}

/// A via of one diameter on every layer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Via {
    pub position: Point,
    pub size: i64,
    pub drill: i64,
    /// `through`, `blind`, `buried` or `micro`.
    pub via_type: String,
    pub layers: (String, String),
    pub net: String,
}

/// What the routed board adds, and what stops it being an addition.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Comparison {
    /// The new copper, in the routed file's order.
    pub tracks: Vec<Track>,
    pub vias: Vec<Via>,
    /// How many tracks, arcs and vias both boards have.
    pub unchanged: usize,
    /// Why the routed board is not the board plus tracks and vias; empty when
    /// it is.
    pub differences: Vec<String>,
    /// What the new copper has in the file that the board will not get.
    pub not_carried: Vec<String>,
    /// The nets that own a copper zone on the board KiCad holds.
    pub zone_nets: BTreeSet<String>,
    /// Whether that board has a copper zone at all, on a net or not, a
    /// footprint's own among them: its fill does not know the new copper.
    pub has_pours: bool,
}

/// Which of the two boards could not be read, and why.
#[derive(Debug, PartialEq, Eq)]
pub enum Unreadable {
    Board(String),
    Routed(String),
}

/// How many names a difference spells out before it only counts the rest.
const LISTED: usize = 8;

/// Compare `routed`, the text of the board file a router wrote, with `board`,
/// KiCad's text of the board it holds.
pub fn compare(board: &str, routed: &str) -> Result<Comparison, Unreadable> {
    let board = Board::read(board).map_err(Unreadable::Board)?;
    let routed = Board::read(routed).map_err(Unreadable::Routed)?;
    let mut result = Comparison {
        zone_nets: board.zone_nets.clone(),
        has_pours: board.has_pours,
        ..Comparison::default()
    };

    let held: HashSet<&Copper> = board.copper.iter().map(|item| &item.copper).collect();
    let mut seen: HashSet<&Copper> = HashSet::new();
    let mut unusable: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut exposed: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let (mut locked, mut free) = (0, 0);
    for item in &routed.copper {
        if !seen.insert(&item.copper) || held.contains(&item.copper) {
            continue;
        }
        if let Some(reason) = &item.unsupported {
            unusable
                .entry(reason)
                .or_default()
                .push(item.copper.place());
            continue;
        }
        if let Some(setting) = item
            .unprotected
            .iter()
            .find(|setting| board.protected.contains(*setting))
        {
            exposed
                .entry(setting)
                .or_default()
                .push(item.copper.place());
            continue;
        }
        locked += usize::from(item.locked);
        free += usize::from(item.free);
        match &item.copper {
            Copper::Track(track) => result.tracks.push(track.clone()),
            Copper::Via(via) => result.vias.push(via.clone()),
            Copper::Other { .. } => {}
        }
    }
    result.unchanged = held.iter().filter(|copper| seen.contains(**copper)).count();

    let missing: Vec<&Copper> = {
        let mut once = HashSet::new();
        board
            .copper
            .iter()
            .map(|item| &item.copper)
            .filter(|copper| !seen.contains(copper) && once.insert(*copper))
            .collect()
    };
    if !missing.is_empty() {
        let nets: BTreeSet<&str> = missing.iter().map(|copper| copper.net()).collect();
        result.differences.push(format!(
            "it lacks {} track{} or via{} the board has, on {}",
            missing.len(),
            plural(missing.len()),
            plural(missing.len()),
            listed(nets.iter().map(|net| net_label(net)))
        ));
    }
    for (reason, places) in unusable {
        result.differences.push(format!(
            "{} new item{} {reason}: {}",
            places.len(),
            if places.len() == 1 { " is" } else { "s are" },
            listed(places.iter().cloned())
        ));
    }
    for (setting, places) in exposed {
        result.differences.push(format!(
            "{} new via{} the {setting} the board's setup gives every via, which apply_copper \
             cannot do: {}",
            places.len(),
            if places.len() == 1 {
                " turns off"
            } else {
                "s turn off"
            },
            listed(places.iter().cloned())
        ));
    }
    compare_footprints(
        &board.footprints,
        &routed.footprints,
        &mut result.differences,
    );
    for ((what, held), (_, given)) in board.fixed.iter().zip(&routed.fixed) {
        compare_fixed(what, held, given, &mut result.differences);
    }
    // Each KiCad writes some of the same parts its own way.
    if !result.differences.is_empty() && board.version != routed.version {
        result.differences.insert(
            0,
            format!(
                "it is in board file format {}, and KiCad holds the board in {}, which writes some \
                 of the same parts otherwise: save the board in KiCad and route a copy of that file",
                routed.version, board.version
            ),
        );
    }
    if locked > 0 {
        result.not_carried.push(format!(
            "{locked} new item{} locked in the routed file; the board gets unlocked copper",
            if locked == 1 { " is" } else { "s are" }
        ));
    }
    if free > 0 {
        result.not_carried.push(format!(
            "{free} new via{} marked free in the routed file; the board gets vias that take the \
             net of the copper they touch",
            if free == 1 { " is" } else { "s are" }
        ));
    }
    Ok(result)
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

fn net_label(net: &str) -> String {
    if net.is_empty() {
        "no net".to_string()
    } else {
        net.to_string()
    }
}

/// The first [`LISTED`] names and how many more there are.
fn listed(names: impl ExactSizeIterator<Item = String>) -> String {
    let more = names.len().saturating_sub(LISTED);
    let mut text = names.take(LISTED).collect::<Vec<_>>().join(", ");
    if more > 0 {
        text.push_str(&format!(" and {more} more"));
    }
    text
}

// ─── A board as the comparison sees it ───────────────────────────────────────

/// One track, arc or via by net and geometry: what makes two of them the same.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Copper {
    Track(Track),
    Via(Via),
    /// An arc, or a track or via with more to it than [`Track`] and [`Via`]
    /// hold: its canonical text.
    Other {
        kind: &'static str,
        text: String,
        net: String,
        at: Point,
    },
}

impl Copper {
    fn net(&self) -> &str {
        match self {
            Self::Track(track) => &track.net,
            Self::Via(via) => &via.net,
            Self::Other { net, .. } => net,
        }
    }

    fn place(&self) -> String {
        let (kind, (x, y)) = match self {
            Self::Track(track) => ("track", track.start),
            Self::Via(via) => ("via", via.position),
            Self::Other { kind, at, .. } => (*kind, *at),
        };
        format!(
            "{kind} on {} at ({}, {})",
            net_label(self.net()),
            mm(x),
            mm(y)
        )
    }
}

fn mm(nm: i64) -> f64 {
    nm as f64 / 1e6
}

/// A track with its ends in one order, so its direction does not count.
fn undirected(mut track: Track) -> Track {
    if track.end < track.start {
        std::mem::swap(&mut track.start, &mut track.end);
    }
    track
}

struct Item {
    copper: Copper,
    locked: bool,
    free: bool,
    /// Why `apply_copper` cannot create it, completing "is" or "are".
    unsupported: Option<String>,
    /// The [`PROTECTIONS`] a via turns off for itself, each with its side.
    unprotected: Vec<String>,
}

/// A footprint: its name for a person, its pose, and its pads and copper.
struct Footprint {
    reference: String,
    pose: String,
    copper: BTreeMap<String, usize>,
}

/// How many times the board has each item of one kind, by canonical text, with
/// the name a difference gives it.
type Counted = BTreeMap<String, (usize, String)>;

struct Board {
    /// The board file format, a date.
    version: String,
    copper: Vec<Item>,
    footprints: BTreeMap<String, Footprint>,
    /// The zones, the outline, the copper drawings and the copper layers, in
    /// that order on every board.
    fixed: Vec<(&'static str, Counted)>,
    zone_nets: BTreeSet<String>,
    has_pours: bool,
    /// What the setup protects every via with, as [`protections`] names it.
    protected: BTreeSet<String>,
}

impl Board {
    fn read(text: &str) -> Result<Self, String> {
        let tree = parse_sexp(text).map_err(|error| error.to_string())?;
        if tree.head() != Some("kicad_pcb") {
            return Err("it is not a KiCad board file".to_string());
        }
        let nets = Nets(
            tree.find_all("net")
                .into_iter()
                .filter_map(|net| Some((net_id(net)?.to_string(), net_name(net)?.to_string())))
                .collect(),
        );
        let mut board = Board {
            version: tree
                .find("version")
                .and_then(|version| version.get(1)?.as_str())
                .unwrap_or_default()
                .to_string(),
            copper: Vec::new(),
            footprints: BTreeMap::new(),
            fixed: Vec::new(),
            zone_nets: BTreeSet::new(),
            has_pours: false,
            // KiCad tents both sides of a via unless the setup says not to.
            protected: ["tenting front", "tenting back"].map(String::from).into(),
        };
        if let Some(setup) = tree.find("setup") {
            if setup.find("tenting").is_some() {
                board.protected.clear();
            }
            board.protected.extend(protections(setup, true));
        }
        let (mut zones, mut outline, mut drawings, mut layers) = (
            Counted::new(),
            Counted::new(),
            Counted::new(),
            Counted::new(),
        );
        let count = |counted: &mut Counted, text: String, name: String| {
            counted.entry(text).or_insert((0, name)).0 += 1;
        };
        for node in tree.children().unwrap_or(&[]) {
            match node.head() {
                Some("segment") => board.copper.push(read_track(node, &nets)?),
                Some("via") => board.copper.push(read_via(node, &nets)?),
                Some("arc") => {
                    let copper = other("arc", node, &nets, "start")?;
                    board
                        .copper
                        .push(item(node, copper, Some("an arc".to_string())));
                }
                Some("footprint" | "module") => {
                    let (key, footprint) = read_footprint(node, &nets)?;
                    board.has_pours |= node
                        .find_all("zone")
                        .iter()
                        .any(|zone| zone.find("keepout").is_none());
                    // Two footprints with one UUID stay two.
                    let mut unique = key.clone();
                    let mut copy = 1;
                    while board.footprints.contains_key(&unique) {
                        copy += 1;
                        unique = format!("{key} {copy}");
                    }
                    board.footprints.insert(unique, footprint);
                }
                Some("zone") => {
                    let net = zone_net(node, &nets)?;
                    let keepout = node.find("keepout").is_some();
                    board.has_pours |= !keepout;
                    if !keepout && !net.is_empty() {
                        board.zone_nets.insert(net.clone());
                    }
                    let name = if keepout {
                        "a rule area".to_string()
                    } else {
                        format!("a zone on {}", net_label(&net))
                    };
                    count(
                        &mut zones,
                        format!("{net} {}", canonical(node, ZONE_SKIPPED, &nets)?),
                        name,
                    );
                }
                Some("layers") => {
                    for layer in node.children().unwrap_or(&[]) {
                        if let Some(name) = layer.get(1).and_then(SexpNode::as_str)
                            && name.ends_with(".Cu")
                        {
                            count(&mut layers, name.to_string(), name.to_string());
                        }
                    }
                }
                Some(head) if head.starts_with("gr_") || OTHER_DRAWINGS.contains(&head) => {
                    let into = match drawing_layer(node) {
                        Drawing::Outline => &mut outline,
                        Drawing::Copper => &mut drawings,
                        Drawing::Neither => continue,
                    };
                    count(
                        into,
                        canonical(node, SKIPPED, &nets)?,
                        format!("a {head} drawing"),
                    );
                }
                _ => {}
            }
        }
        board.fixed = vec![
            ("zones", zones),
            ("board outline", outline),
            ("copper drawings", drawings),
            ("copper layers", layers),
        ];
        Ok(board)
    }
}

/// The names behind the net numbers KiCad 9 and older write.
struct Nets(HashMap<String, String>);

impl Nets {
    /// The name a `(net …)` node stands for. A number with no name behind it
    /// is an error: a file can hold both spellings, and copper on an unnamed
    /// number would otherwise be compared as copper on no net.
    fn name(&self, node: &SexpNode) -> Result<String, String> {
        if let Some(name) = net_name(node) {
            return Ok(name.to_string());
        }
        match net_id(node) {
            Some("0") => Ok(String::new()),
            Some(id) => self
                .0
                .get(id)
                .cloned()
                .ok_or_else(|| format!("it uses net number {id}, which it does not name")),
            None => Err("it has a net with neither a name nor a number".to_string()),
        }
    }

    fn of(&self, item: &SexpNode) -> Result<String, String> {
        item.find("net")
            .map_or(Ok(String::new()), |net| self.name(net))
    }
}

/// A zone's net: `(net N)` beside `(net_name "…")` in the older formats.
fn zone_net(zone: &SexpNode, nets: &Nets) -> Result<String, String> {
    match zone.find_str("net_name") {
        Some(name) => Ok(name.to_string()),
        None => nets.of(zone),
    }
}

/// The nanometres of the `n`-th child, rounded as KiCad's reader rounds.
fn nm(node: &SexpNode, n: usize) -> Option<i64> {
    node.get_f64(n)
        .filter(|value| value.is_finite() && value.abs() < 1e6)
        .map(|value| (value * 1e6).round() as i64)
}

fn point(node: &SexpNode, tag: &str) -> Option<Point> {
    let point = node.find(tag)?;
    Some((nm(point, 1)?, nm(point, 2)?))
}

fn length(node: &SexpNode, tag: &str) -> Option<i64> {
    nm(node.find(tag)?, 1)
}

fn string(node: &SexpNode, tag: &str) -> Option<String> {
    node.find_str(tag).map(str::to_string)
}

fn item(node: &SexpNode, copper: Copper, unsupported: Option<String>) -> Item {
    Item {
        copper,
        locked: copperpour_sexp::text_bounds::flag(node, "locked"),
        free: copperpour_sexp::text_bounds::flag(node, "free"),
        unsupported,
        unprotected: Vec::new(),
    }
}

/// What KiCad can do to a via against solder and dirt. The board's setup says
/// it for every via, and a via that says otherwise keeps its own.
const PROTECTIONS: [&str; 5] = ["tenting", "covering", "plugging", "capping", "filling"];

/// The sides, `tenting front` and so on, that the [`PROTECTIONS`] of `node`
/// set to `wanted`: `(tenting front back)` in the older format,
/// `(tenting (front yes) (back no))` and `(capping no)` in the newer.
fn protections(node: &SexpNode, wanted: bool) -> Vec<String> {
    let mut found = Vec::new();
    for name in PROTECTIONS {
        let Some(setting) = node.find(name) else {
            continue;
        };
        for child in setting.children().unwrap_or(&[]).iter().skip(1) {
            let (side, value) = match child.as_str() {
                Some(side @ ("front" | "back")) => (Some(side), "yes"),
                Some(value) => (None, value),
                None => (
                    child.head(),
                    child.get(1).and_then(SexpNode::as_str).unwrap_or_default(),
                ),
            };
            if value == if wanted { "yes" } else { "no" } {
                match side {
                    Some(side) => found.push(format!("{name} {side}")),
                    None => found.push(name.to_string()),
                }
            }
        }
    }
    found
}

fn other(kind: &'static str, node: &SexpNode, nets: &Nets, at: &str) -> Result<Copper, String> {
    let at = point(node, at).ok_or_else(|| format!("it has a {kind} without a position"))?;
    let mut text = canonical(node, SKIPPED, nets)?;
    if kind == "arc" {
        // Its ends in one order, so its direction does not count.
        let mut ends = [point(node, "start"), point(node, "end")];
        ends.sort_unstable();
        text = format!(
            "{ends:?} {}",
            canonical(node, &[SKIPPED, &["start", "end"]].concat(), nets)?
        );
    }
    Ok(Copper::Other {
        kind,
        text,
        net: nets.of(node)?,
        at,
    })
}

fn read_track(node: &SexpNode, nets: &Nets) -> Result<Item, String> {
    if let Some(extra) = extra_setting(
        node,
        &[
            "start", "end", "width", "layer", "net", "uuid", "tstamp", "locked", "status",
        ],
    ) {
        let reason = format!("a track with its own {extra}, which apply_copper cannot create");
        return Ok(item(
            node,
            other("track", node, nets, "start")?,
            Some(reason),
        ));
    }
    let track = (|| {
        Some(Track {
            start: point(node, "start")?,
            end: point(node, "end")?,
            width: length(node, "width")?,
            layer: string(node, "layer")?,
            net: String::new(),
        })
    })()
    .ok_or("it has a track without its ends, width or layer")?;
    let track = undirected(Track {
        net: nets.of(node)?,
        ..track
    });
    Ok(item(node, Copper::Track(track), None))
}

fn read_via(node: &SexpNode, nets: &Nets) -> Result<Item, String> {
    if let Some(extra) = extra_setting(
        node,
        &[
            "at", "size", "drill", "layers", "net", "uuid", "tstamp", "locked", "free", "status",
        ],
    ) {
        let reason = format!("a via with its own {extra}, which apply_copper cannot create");
        return Ok(item(node, other("via", node, nets, "at")?, Some(reason)));
    }
    let via = (|| {
        let layers = node.find("layers")?;
        Some(Via {
            position: point(node, "at")?,
            size: length(node, "size")?,
            drill: length(node, "drill")?,
            via_type: ["blind", "buried", "micro"]
                .into_iter()
                .find(|kind| node.get(1).and_then(SexpNode::as_str) == Some(*kind))
                .unwrap_or("through")
                .to_string(),
            layers: (
                layers.get(1)?.as_str()?.to_string(),
                layers.get(2)?.as_str()?.to_string(),
            ),
            net: String::new(),
        })
    })()
    .ok_or("it has a via without its position, size, drill or layers")?;
    let via = Via {
        net: nets.of(node)?,
        ..via
    };
    Ok(Item {
        unprotected: protections(node, false),
        ..item(node, Copper::Via(via), None)
    })
}

/// The first setting of `node` outside `known` that says something: KiCad
/// writes some of a via's as `none` or `no`, which is a via without them.
fn extra_setting<'a>(node: &'a SexpNode, known: &[&str]) -> Option<&'a str> {
    fn says_nothing(node: &SexpNode) -> bool {
        node.children().unwrap_or(&[]).iter().skip(1).all(|child| {
            child
                .as_str()
                .map_or_else(|| says_nothing(child), |text| matches!(text, "none" | "no"))
        })
    }
    node.children()?
        .iter()
        .filter_map(|child| Some((child, child.head()?)))
        // An empty list, as `(remove_unused_layers)`, turns its setting on.
        .find(|(child, head)| {
            !known.contains(head)
                && *head != ZONE_CONTACTS
                && (child.children().is_some_and(|c| c.len() == 1) || !says_nothing(child))
        })
        .map(|(_, head)| head)
}

/// What KiCad draws besides its `gr_…` and `fp_…` items, on the board or in a
/// footprint. It is copper on a copper layer, but no outline on Edge.Cuts.
const OTHER_DRAWINGS: [&str; 4] = ["dimension", "table", "barcode", "target"];

enum Drawing {
    Outline,
    Copper,
    Neither,
}

/// Where KiCad draws `node`. It takes a dimension's layer from the text in it,
/// and puts a shape, a board's text or a table that names no layer on F.Cu.
fn drawing_layer(node: &SexpNode) -> Drawing {
    let head = node.head().unwrap_or_default();
    let shown = match head {
        "dimension" => node.find("gr_text"),
        _ => None,
    };
    let on = shown
        .filter(|text| text.find("layer").is_some())
        .unwrap_or(node);
    let names: Vec<&str> = ["layer", "layers"]
        .iter()
        .filter_map(|tag| on.find(tag))
        .flat_map(|layer| layer.children().unwrap_or(&[]).iter().skip(1))
        .filter_map(SexpNode::as_str)
        .collect();
    let by_default = names.is_empty()
        && (head.starts_with("gr_")
            || (head.starts_with("fp_") && head != "fp_text")
            || head == "table");
    if names.contains(&"Edge.Cuts") && !OTHER_DRAWINGS.contains(&head) {
        Drawing::Outline
    } else if by_default || names.iter().any(|name| name.ends_with(".Cu")) {
        Drawing::Copper
    } else {
        Drawing::Neither
    }
}

/// A footprint under its UUID, or its reference where the file has none, with
/// the pads, copper and outline it brings to the board.
fn read_footprint(node: &SexpNode, nets: &Nets) -> Result<(String, Footprint), String> {
    let reference = node
        .property_value("Reference")
        .or_else(|| {
            node.find_all("fp_text")
                .into_iter()
                .find(|text| text.get(1).and_then(SexpNode::as_str) == Some("reference"))?
                .get(2)?
                .as_str()
        })
        .unwrap_or("a footprint without a reference")
        .to_string();
    let key = string(node, "uuid")
        .or_else(|| string(node, "tstamp"))
        .unwrap_or_else(|| reference.clone());
    let at = node
        .find("at")
        .ok_or_else(|| format!("{reference} has no position"))?;
    let mut copper = BTreeMap::new();
    for child in node.children().unwrap_or(&[]) {
        let text = match child.head() {
            Some("pad") => canonical(child, PAD_SKIPPED, nets)?,
            Some("zone") => format!(
                "{} {}",
                zone_net(child, nets)?,
                canonical(child, ZONE_SKIPPED, nets)?
            ),
            Some(head)
                if (head.starts_with("fp_")
                    || OTHER_DRAWINGS.contains(&head)
                    || (head == "property" && !hidden(child)))
                    && !matches!(drawing_layer(child), Drawing::Neither) =>
            {
                canonical(child, SKIPPED, nets)?
            }
            _ => continue,
        };
        *copper.entry(text).or_default() += 1;
    }
    Ok((
        key,
        Footprint {
            pose: format!(
                "({}, {}) at {} degrees on {}",
                nm(at, 1).map_or(f64::NAN, mm),
                nm(at, 2).map_or(f64::NAN, mm),
                at.get_f64(3).unwrap_or(0.0).rem_euclid(360.0),
                node.find_str("layer").unwrap_or("no layer")
            ),
            reference,
            copper,
        },
    ))
}

/// Whether a footprint's field is not drawn. KiCad takes `hide`, `(hide)` and
/// `(hide yes)`, of the field or of its `effects`.
fn hidden(field: &SexpNode) -> bool {
    [Some(field), field.find("effects")]
        .into_iter()
        .flatten()
        .flat_map(|node| node.children().unwrap_or(&[]))
        .any(|child| match child {
            SexpNode::Atom(text) => text == "hide",
            _ => {
                child.head() == Some("hide")
                    && child.get(1).and_then(SexpNode::as_str) != Some("no")
            }
        })
}

/// The inner layers on which a pad or via without unused layers meets a zone:
/// a refill writes them anew.
const ZONE_CONTACTS: &str = "zone_layer_connections";

/// What never makes two items differ.
const SKIPPED: &[&str] = &["uuid", "tstamp", "locked", ZONE_CONTACTS];

/// For a pad, also what describes the pin rather than its copper or hole.
const PAD_SKIPPED: &[&str] = &[
    "uuid",
    "tstamp",
    "locked",
    ZONE_CONTACTS,
    "pinfunction",
    "pintype",
];

/// For a zone, also its fill, which a refill replaces, its net, compared by
/// name, and how its outline is drawn on screen.
const ZONE_SKIPPED: &[&str] = &[
    "uuid",
    "tstamp",
    "locked",
    "net",
    "net_name",
    "name",
    "hatch",
    "filled_polygon",
    "fill_segments",
    "filled_areas_thickness",
];

/// `node` as text that does not depend on how its numbers are written, without
/// the children `skipped` names. A dimension is without the text it shows too:
/// KiCad works that out anew, in the units and with the decimal sign of the
/// program that has the board, and keeps what a user typed as `override_value`.
fn canonical(node: &SexpNode, skipped: &[&str], nets: &Nets) -> Result<String, String> {
    fn write(
        node: &SexpNode,
        skipped: &[&str],
        nets: &Nets,
        in_dimension: bool,
        out: &mut String,
    ) -> Result<(), String> {
        match node {
            SexpNode::Str(text) => out.push_str(&format!("{text:?}")),
            SexpNode::Atom(text) => match text.parse::<f64>() {
                Ok(value) if value.is_finite() && value.abs() < 1e9 => {
                    out.push_str(&((value * 1e6).round() as i64).to_string());
                }
                _ => out.push_str(text),
            },
            SexpNode::List(children) => {
                let head = node.head();
                if head == Some("net") {
                    out.push_str(&format!("(net {:?})", nets.name(node)?));
                    return Ok(());
                }
                out.push('(');
                for (n, child) in children.iter().enumerate() {
                    let shown = in_dimension
                        && ((head == Some("gr_text") && n == 1)
                            || child.head() == Some("render_cache"));
                    // Whether a zone is filled now is not one of its settings,
                    // and KiCad 9 does not write that it removes every island.
                    let filled = head == Some("fill")
                        && (matches!(child, SexpNode::Atom(text) if text == "yes")
                            || (child.head() == Some("island_removal_mode")
                                && child.get(1).and_then(SexpNode::as_str) == Some("0")));
                    if shown || filled || child.head().is_some_and(|head| skipped.contains(&head)) {
                        continue;
                    }
                    write(child, skipped, nets, in_dimension, out)?;
                    out.push(' ');
                }
                out.push(')');
            }
        }
        Ok(())
    }
    let mut out = String::new();
    let in_dimension = node.head() == Some("dimension");
    write(node, skipped, nets, in_dimension, &mut out)?;
    Ok(out)
}

// ─── What must be the same ───────────────────────────────────────────────────

fn compare_footprints(
    board: &BTreeMap<String, Footprint>,
    routed: &BTreeMap<String, Footprint>,
    differences: &mut Vec<String>,
) {
    let (mut gone, mut moved, mut changed) = (Vec::new(), Vec::new(), Vec::new());
    // A file whose footprints have no UUID, or others, still has them under
    // their references; one that names a single part on each side is that part.
    let unmatched = |these: &BTreeMap<String, Footprint>, those: &BTreeMap<String, Footprint>| {
        let mut keys: HashMap<String, Option<String>> = HashMap::new();
        for (key, footprint) in these.iter().filter(|(key, _)| !those.contains_key(*key)) {
            keys.entry(footprint.reference.clone())
                .and_modify(|only| *only = None)
                .or_insert_with(|| Some(key.clone()));
        }
        keys
    };
    let given = unmatched(routed, board);
    let paired: BTreeMap<String, String> = unmatched(board, routed)
        .into_iter()
        .filter_map(|(reference, held)| Some((held?, given.get(&reference)?.clone()?)))
        .collect();
    for (key, held) in board {
        match routed.get(paired.get(key).unwrap_or(key)) {
            None => gone.push(held.reference.clone()),
            Some(given) if given.pose != held.pose => moved.push(format!(
                "{} (board {}, routed file {})",
                held.reference, held.pose, given.pose
            )),
            Some(given) if !same_copper(&held.copper, &given.copper) => {
                changed.push(held.reference.clone());
            }
            Some(_) => {}
        }
    }
    let taken: HashSet<&String> = paired.values().collect();
    let added: Vec<String> = routed
        .iter()
        .filter(|(key, _)| !board.contains_key(*key) && !taken.contains(key))
        .map(|(_, given)| given.reference.clone())
        .collect();
    for (names, what) in [
        (gone, "it lacks footprints the board has"),
        (added, "it has footprints the board lacks"),
        (moved, "footprints are not where the board has them"),
        (
            changed,
            "pads, pad nets or footprint copper differ from the board's",
        ),
    ] {
        if !names.is_empty() {
            differences.push(format!("{what}: {}", listed(names.into_iter())));
        }
    }
}

/// Whether two footprints have the same pads and copper. KiCad keeps a pad's
/// place on the board and works out its place in the footprint anew when it
/// writes, so a turned part's can come back a nanometre away.
fn same_copper(held: &BTreeMap<String, usize>, given: &BTreeMap<String, usize>) -> bool {
    let left = |these: &BTreeMap<String, usize>, those: &BTreeMap<String, usize>| -> Vec<String> {
        these
            .iter()
            .flat_map(|(text, count)| {
                let more = count.saturating_sub(those.get(text).copied().unwrap_or(0));
                std::iter::repeat_n(text.clone(), more)
            })
            .collect()
    };
    let (held, mut given) = (left(held, given), left(given, held));
    held.len() == given.len()
        && held.iter().all(|text| {
            given
                .iter()
                .position(|other| nearly_same(text, other))
                .map(|found| given.swap_remove(found))
                .is_some()
        })
}

/// Whether two [`canonical`] texts differ in nothing but the coordinates of
/// points, each by no more than two nanometres.
fn nearly_same(one: &str, other: &str) -> bool {
    const POINTS: [&str; 6] = ["at", "xy", "start", "mid", "end", "center"];
    fn words(text: &str) -> impl Iterator<Item = &str> {
        text.split_inclusive(['(', ')', ' '])
    }
    // The head of the list the words are in and how many of its values came.
    let (mut head, mut value) = ("", 0);
    let mut others = words(other);
    for word in words(one) {
        let Some(other) = others.next() else {
            return false;
        };
        let bare = word.trim_end_matches(['(', ')', ' ']);
        if !bare.is_empty() {
            value += 1;
            if value == 1 {
                head = bare;
            }
        }
        if word != other {
            let nm = |word: &str| word.trim_end().parse::<i64>().ok();
            let near = POINTS.contains(&head)
                && matches!(value, 2 | 3)
                && matches!((nm(word), nm(other)), (Some(a), Some(b)) if a.abs_diff(b) <= 2);
            if !near {
                return false;
            }
        }
        if word.ends_with(['(', ')']) {
            (head, value) = ("", 0);
        }
    }
    others.next().is_none()
}

fn compare_fixed(what: &str, board: &Counted, routed: &Counted, differences: &mut Vec<String>) {
    let only_in = |these: &Counted, those: &Counted| -> Vec<String> {
        these
            .iter()
            .filter(|(text, (count, _))| those.get(*text).map_or(0, |(count, _)| *count) < *count)
            .map(|(_, (_, name))| name.clone())
            .collect()
    };
    let (lacks, adds) = (only_in(board, routed), only_in(routed, board));
    let mut parts = Vec::new();
    if !lacks.is_empty() {
        parts.push(format!(
            "it lacks {}, as the board has it",
            listed(lacks.into_iter())
        ));
    }
    if !adds.is_empty() {
        parts.push(format!(
            "it has {}, which the board does not",
            listed(adds.into_iter())
        ));
    }
    if !parts.is_empty() {
        differences.push(format!("its {what}: {}", parts.join("; ")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = r#"(kicad_pcb (version 20241229)
	(layers (0 "F.Cu" signal) (2 "B.Cu" signal) (25 "Edge.Cuts" user))"#;
    const REST: &str = r#"
	(footprint "R" (layer "F.Cu") (uuid "r1") (at 10 10 90)
		(property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
		(pad "1" smd rect (at -1 0) (size 1 1) (layers "F.Cu" "F.Mask") (net "A") (pintype "passive") (uuid "p1"))
		(pad "2" smd rect (at 1 0) (size 1 1) (layers "F.Cu" "F.Mask") (net "B") (uuid "p2")))
	(gr_rect (start 0 0) (end 50 50) (stroke (width 0.05) (type default)) (layer "Edge.Cuts") (uuid "e1"))
	(segment (start 1 2) (end 3 4) (width 0.2) (layer "F.Cu") (net "A") (uuid "s1"))
	(via (at 5 5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "A") (uuid "v1"))
	(zone (net "GND") (layer "B.Cu") (uuid "z1") (hatch edge 0.5) (connect_pads (clearance 0.25)) (min_thickness 0.25)
		(fill (thermal_gap 0.25) (thermal_bridge_width 0.25)) (polygon (pts (xy 0 0) (xy 9 0) (xy 9 9)))))"#;

    fn board() -> String {
        format!("{HEAD}{REST}")
    }

    /// The board with `text` before its last parenthesis.
    fn with(text: &str) -> String {
        format!("{}{text})", board().strip_suffix(')').unwrap())
    }

    /// The board with `text` in its footprint.
    fn in_part(text: &str) -> String {
        board().replace(r#"(pad "1""#, &format!(r#"{text} (pad "1""#))
    }

    fn compared(routed: &str) -> Comparison {
        compare(&board(), routed).unwrap()
    }

    const NEW_TRACK: &str =
        r#"(segment (start 7 7) (end 6.5 7.0000004) (width 0.25) (layer "B.Cu") (net "B"))"#;
    const NEW_VIA: &str =
        r#"(via (at 7 7) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "B"))"#;

    const DIMENSION: &str = r#"(dimension (type aligned) (layer "F.Cu") (uuid "d1") (pts (xy 1 1) (xy 9 1)) (height 2)
		(format (prefix "") (suffix "") (units 3) (units_format 1) (precision 4)) (style (thickness 0.2) (arrow_length 1.27))
		(gr_text "8 mm" (at 5 2 0) (layer "F.Cu") (uuid "d1") (effects (font (size 1 1) (thickness 0.15)))))"#;
    const TABLE: &str = r#"(table (column_count 1) (uuid "t1") (layer "F.Cu") (border (external yes) (header yes) (stroke (width 0.1) (type solid)))
		(separators (rows yes) (cols yes) (stroke (width 0.1) (type solid))) (column_widths 3) (row_heights 2)
		(cells (table_cell "rev" (start 1 1) (end 4 3) (span 1 1) (layer "F.Cu") (uuid "t2"))))"#;
    const BARCODE: &str = r#"(barcode (at 5 5 0) (layer "F.Cu") (size 5 5) (text "X1") (text_height 1.27) (type qr) (ecc_level L) (hide no) (knockout no) (uuid "b1"))"#;
    const TARGET: &str =
        r#"(target plus (at 5 5) (size 4) (width 0.2) (layer "F.Cu") (uuid "g1"))"#;

    #[test]
    fn a_board_equals_itself() {
        assert_eq!(
            compared(&board()),
            Comparison {
                unchanged: 2,
                zone_nets: BTreeSet::from(["GND".to_string()]),
                has_pours: true,
                ..Comparison::default()
            }
        );
    }

    /// Another format is named only when something differs, and then first.
    #[test]
    fn another_file_format_is_named_as_a_likely_reason() {
        let older = with(NEW_TRACK).replace("20241229", "20240108");
        assert_eq!(compared(&older).differences, Vec::<String>::new());
        let found = compared(&older.replace("(at 10 10 90)", "(at 11 10 90)")).differences;
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found[0].starts_with(
                "it is in board file format 20240108, and KiCad holds the board in 20241229"
            ),
            "{found:?}"
        );
    }

    #[test]
    fn new_tracks_and_vias_are_the_addition() {
        let found = compared(&with(&format!("{NEW_TRACK}{NEW_VIA}{NEW_TRACK}")));
        assert_eq!(found.differences, Vec::<String>::new());
        assert_eq!(
            found.tracks,
            [Track {
                start: (6_500_000, 7_000_000),
                end: (7_000_000, 7_000_000),
                width: 250_000,
                layer: "B.Cu".into(),
                net: "B".into(),
            }]
        );
        assert_eq!(found.vias.len(), 1);
        assert_eq!(found.vias[0].via_type, "through");
        assert_eq!(found.unchanged, 2);
        assert_eq!(found.not_carried, Vec::<String>::new());
    }

    /// What a router rewrites without changing the board: UUIDs, a track's
    /// direction, how a number is written, locks, a pin's type, zone fills and
    /// fields KiCad writes with nothing in them.
    #[test]
    fn what_does_not_change_the_copper_is_not_a_difference() {
        let routed = board()
            .replace("(start 1 2) (end 3 4)", "(start 3.000000 4.0) (end 1 2.0)")
            .replace(r#"(uuid "s1")"#, r#"(uuid "other") (locked yes)"#)
            .replace(
                r#"(uuid "v1")"#,
                "(tenting none) (capping none) (filling none) (remove_unused_layers no)",
            )
            .replace(r#"(uuid "p1")"#, "")
            .replace(r#"(pintype "passive")"#, "")
            .replace(r#"(uuid "r1")"#, r#"(uuid "r1") (locked yes) (descr "x")"#)
            .replace(
                "(fill (thermal_gap",
                "(filled_polygon (layer \"B.Cu\") (pts (xy 1 1))) (fill yes (thermal_gap",
            );
        let found = compared(&routed);
        assert_eq!(found.differences, Vec::<String>::new());
        assert_eq!((found.tracks.len(), found.vias.len()), (0, 0));
        assert_eq!(found.unchanged, 2);
    }

    #[test]
    fn net_numbers_are_read_by_the_name_the_file_gives_them() {
        let numbered = with(&NEW_TRACK.replace(r#"(net "B")"#, "(net 2)"));
        let named = numbered.replacen("(layers (0", "(net 0 \"\") (net 2 \"B\") (layers (0", 1);
        assert_eq!(compared(&named).tracks[0].net, "B");
        assert_eq!(
            compare(&board(), &numbered),
            Err(Unreadable::Routed(
                "it uses net number 2, which it does not name".to_string()
            ))
        );
    }

    #[test]
    fn each_change_that_is_not_new_copper_is_named() {
        for (routed, expected) in [
            (
                board().replace("(end 3 4)", "(end 3 4.1)"),
                "it lacks 1 track or via the board has, on A",
            ),
            (
                board().replace("(at 10 10 90)", "(at 10 11 90)"),
                "footprints are not where the board has them: R1 (board (10, 10) at 90 degrees \
                 on F.Cu, routed file (10, 11) at 90 degrees on F.Cu)",
            ),
            (
                board().replace(r#"(net "B") (uuid "p2")"#, r#"(net "C") (uuid "p2")"#),
                "pads, pad nets or footprint copper differ from the board's: R1",
            ),
            (
                board()
                    .replace(r#"(uuid "r1")"#, r#"(uuid "r9")"#)
                    .replace(r#""Reference" "R1""#, r#""Reference" "R9""#),
                "it lacks footprints the board has: R1",
            ),
            (
                with(r#"(footprint "R" (layer "F.Cu") (at 20 20) (property "Reference" "R9"))"#),
                "it has footprints the board lacks: R9",
            ),
            // A third nanometre is not rounding, and nor is a turned pad.
            (
                board().replace("(at 1 0)", "(at 1.000003 0)"),
                "pads, pad nets or footprint copper differ from the board's: R1",
            ),
            (
                board().replace("(at 1 0)", "(at 1 0 0.000001)"),
                "pads, pad nets or footprint copper differ from the board's: R1",
            ),
            (
                board().replace("(at 1 0) (size 1 1)", "(at 1 0) (size 1 1.000001)"),
                "pads, pad nets or footprint copper differ from the board's: R1",
            ),
            (
                with(&NEW_VIA.replace("(net", "(tenting (front yes) (back no)) (net")),
                "1 new item is a via with its own tenting, which apply_copper cannot create: via \
                 on B at (7, 7)",
            ),
            (
                with(&NEW_VIA.replace("(net", "(tenting (back no)) (net")),
                "1 new via turns off the tenting back the board's setup gives every via, which \
                 apply_copper cannot do: via on B at (7, 7)",
            ),
            (
                board().replace("(clearance 0.25)", "(clearance 0.15)"),
                "its zones: it lacks a zone on GND, as the board has it; it has a zone on \
                 GND, which the board does not",
            ),
            (
                board().replace("(end 50 50)", "(end 60 50)"),
                "its board outline: it lacks a gr_rect drawing, as the board has it; it \
                 has a gr_rect drawing, which the board does not",
            ),
            (
                board().replace(
                    r#"(2 "B.Cu" signal)"#,
                    r#"(4 "In1.Cu" signal) (2 "B.Cu" signal)"#,
                ),
                "its copper layers: it has In1.Cu, which the board does not",
            ),
            (
                with(r#"(gr_line (start 1 1) (end 2 2) (layer "F.Cu"))"#),
                "its copper drawings: it has a gr_line drawing, which the board does not",
            ),
            (
                with(DIMENSION),
                "its copper drawings: it has a dimension drawing, which the board does not",
            ),
            (
                with(TABLE),
                "its copper drawings: it has a table drawing, which the board does not",
            ),
            (
                with(BARCODE),
                "its copper drawings: it has a barcode drawing, which the board does not",
            ),
            (
                with(TARGET),
                "its copper drawings: it has a target drawing, which the board does not",
            ),
            (
                with(
                    r#"(arc (start 1 1) (mid 2 2) (end 3 1) (width 0.2) (layer "F.Cu") (net "A"))"#,
                ),
                "1 new item is an arc: arc on A at (1, 1)",
            ),
            (
                with(&NEW_VIA.replace("(net", "(tenting none) (capping yes) (filling yes) (net")),
                "1 new item is a via with its own capping, which apply_copper cannot create: via \
                 on B at (7, 7)",
            ),
            (
                with(&NEW_VIA.replace("(net", "(remove_unused_layers) (net")),
                "1 new item is a via with its own remove_unused_layers, which apply_copper cannot \
                 create: via on B at (7, 7)",
            ),
            (
                with(&NEW_TRACK.replace(r#"(layer "B.Cu")"#, r#"(layers "B.Cu" "B.Mask")"#)),
                "1 new item is a track with its own layers, which apply_copper cannot create: \
                 track on B at (7, 7)",
            ),
        ] {
            let found = compared(&routed);
            assert!(
                found.differences.iter().any(|reason| reason == expected),
                "{expected}\n{:#?}",
                found.differences
            );
        }
    }

    /// They are copper on a copper layer only: KiCad takes none of them on
    /// Edge.Cuts for the outline.
    #[test]
    fn a_dimension_table_barcode_or_target_on_copper_is_compared() {
        let differ = |held: &str, given: &str| {
            let on_board = compare(&with(held), &with(given)).unwrap().differences;
            let on_part = compare(&in_part(held), &in_part(given))
                .unwrap()
                .differences;
            (on_board, on_part)
        };
        for (text, name, from, to) in [
            (DIMENSION, "dimension", "(height 2)", "(height 3)"),
            (TABLE, "table", "rev", "old"),
            (BARCODE, "barcode", "X1", "X2"),
            (TARGET, "target", "(size 4)", "(size 5)"),
        ] {
            let part = "pads, pad nets or footprint copper differ from the board's: R1";
            let lacks = format!("it lacks a {name} drawing, as the board has it");
            let adds = format!("it has a {name} drawing, which the board does not");
            assert_eq!(
                differ(text, &text.replace(from, to)),
                (
                    vec![format!("its copper drawings: {lacks}; {adds}")],
                    vec![part.to_string()]
                )
            );
            assert_eq!(
                differ(text, ""),
                (
                    vec![format!("its copper drawings: {lacks}")],
                    vec![part.to_string()]
                )
            );

            // Another UUID, and any change off the copper, is none.
            assert_eq!(
                differ(text, &text.replace("(uuid \"", "(uuid \"9")),
                (vec![], vec![])
            );
            for layer in ["Dwgs.User", "Edge.Cuts"] {
                let off = text.replace("F.Cu", layer);
                assert_eq!(differ(&off, &off.replace(from, to)), (vec![], vec![]));
                assert_eq!(differ("", &off), (vec![], vec![]));
            }
        }
    }

    /// KiCad writes a dimension's text in the units and with the decimal sign
    /// of the program that saves the board.
    #[test]
    fn a_dimension_that_shows_other_units_is_the_same() {
        let cache = r#""0,315 in" (render_cache "0,315 in" 0 (polygon (pts (xy 5 2))))"#;
        let typed = DIMENSION.replace("(units 3)", r#"(units 3) (override_value "9 mm")"#);
        for (given, same) in [
            (DIMENSION.replace(r#""8 mm""#, r#""0.315 in""#), true),
            (DIMENSION.replace(r#""8 mm""#, cache), true),
            (DIMENSION.replace("(at 5 2 0)", "(at 5 3 0)"), false),
            (typed, false),
        ] {
            let on_board = compare(&with(DIMENSION), &with(&given)).unwrap();
            let on_part = compare(&in_part(DIMENSION), &in_part(&given)).unwrap();
            assert_eq!(on_board.differences.is_empty(), same, "{given}");
            assert_eq!(on_part.differences.is_empty(), same, "{given}");
        }

        // A text of its own is what it says.
        let text = r#"(gr_text "8 mm" (at 5 5) (layer "F.Cu"))"#;
        let found = compare(&with(text), &with(&text.replace('8', "9"))).unwrap();
        assert_eq!(found.differences.len(), 1, "{:?}", found.differences);
    }

    /// Checked with KiCad 10.0.9: which of them its F.Cu Gerber then has.
    #[test]
    fn a_drawing_without_a_layer_is_on_front_copper() {
        let line = "(gr_line (start 1 1) (end 2 2))";
        let (own, text) = (r#"(type aligned) (layer "F.Cu")"#, r#"0) (layer "F.Cu")"#);
        let split = |own_layer: &str, text_layer: &str| {
            DIMENSION
                .replace(own, &format!("(type aligned) {own_layer}"))
                .replace(text, &format!("0) {text_layer}"))
        };
        let user = r#"(layer "Dwgs.User")"#;
        let front = r#"(layer "F.Cu")"#;
        for (text, copper) in [
            (line.to_string(), true),
            (r#"(gr_text "X" (at 5 5))"#.to_string(), true),
            (TABLE.replace(front, ""), true),
            (BARCODE.replace(front, ""), false),
            (TARGET.replace(front, ""), false),
            (split("", front), true),
            (split(user, front), true),
            (split(front, ""), true),
            (split(front, user), false),
            (split("", ""), false),
        ] {
            let found = compared(&with(&text)).differences;
            assert_eq!(!found.is_empty(), copper, "{text}\n{found:?}");
        }
        for (text, copper) in [
            ("(fp_line (start 1 1) (end 2 2))", true),
            (r#"(fp_text user "X" (at 0 0))"#, false),
            (r#"(property "Note" "X" (at 0 0))"#, false),
        ] {
            let found = compared(&in_part(text)).differences;
            assert_eq!(!found.is_empty(), copper, "{text}\n{found:?}");
        }
    }

    /// A field is copper where it is drawn on a copper layer.
    #[test]
    fn a_footprint_field_drawn_on_copper_is_compared() {
        let board = |field: &str| {
            board().replace(
                r#"(pad "1""#,
                &format!(r#"(property "Value" {field} (effects (font (size 1 1)))) (pad "1""#),
            )
        };
        let shown = r#""logo" (at 0 2) (layer "F.Cu")"#;
        let moved = r#""logo" (at 0 3) (layer "F.Cu")"#;
        let hides = |field: &str, hide: &str| format!("{field} {hide}");
        for (held, given, same) in [
            (shown.to_string(), shown.to_string(), true),
            (shown.to_string(), moved.to_string(), false),
            (shown.to_string(), shown.replace("logo", "10k"), false),
            (shown.to_string(), shown.replace("F.Cu", "F.Fab"), false),
            (shown.to_string(), hides(shown, "(hide yes)"), false),
            (shown.to_string(), hides(moved, "(hide no)"), false),
            (hides(shown, "(hide yes)"), hides(moved, "hide"), true),
            (hides(shown, "(hide yes)"), hides(moved, "(hide)"), true),
            (
                hides(shown, "(hide yes)"),
                hides(moved, "(effects (hide yes))"),
                true,
            ),
            (
                shown.replace("F.Cu", "F.Fab"),
                moved.replace("F.Cu", "F.Fab"),
                true,
            ),
        ] {
            let found = compare(&board(&held), &board(&given)).unwrap().differences;
            let expected: &[&str] = if same {
                &[]
            } else {
                &["pads, pad nets or footprint copper differ from the board's: R1"]
            };
            assert_eq!(found, expected, "{held} and {given}");
        }
    }

    /// KiCad works a turned part's pads out anew when it writes them, and a
    /// file written by a script can leave the UUIDs out.
    #[test]
    fn a_rounded_pad_and_a_part_without_its_uuid_are_the_same() {
        let routed = board()
            .replace("(at 1 0)", "(at 1.000001 -0.000002)")
            .replace(r#"(uuid "r1") "#, "")
            .replace(
                "(thermal_bridge_width 0.25)",
                "(thermal_bridge_width 0.25) (island_removal_mode 0)",
            );
        assert_eq!(compared(&routed).differences, Vec::<String>::new());

        // Two parts of one name are not told apart by it.
        let part = |uuid: &str| {
            format!(
                r#"(footprint "R" (layer "F.Cu") {uuid} (at 20 20) (property "Reference" "R1"))"#
            )
        };
        let twice = |uuid: &str| format!("{}{})", board().strip_suffix(')').unwrap(), part(uuid));
        let found = compare(
            &twice(r#"(uuid "r2")"#),
            &twice("").replace(r#"(uuid "r1") "#, ""),
        )
        .unwrap()
        .differences;
        assert_eq!(found.len(), 2, "{found:?}");
    }

    /// A refill of the zones writes on which layers they meet a pad or via that
    /// has no copper on unused ones.
    #[test]
    fn a_refilled_board_is_the_same() {
        let filled = |layers: &str| {
            let on = format!("(remove_unused_layers yes) (zone_layer_connections{layers})");
            board()
                .replace(r#"(uuid "p2")"#, &format!(r#"{on} (uuid "p2")"#))
                .replace(r#"(uuid "v1")"#, &format!(r#"{on} (uuid "v1")"#))
        };
        let found = compare(&filled(""), &filled(r#" "In1.Cu""#)).unwrap();
        assert_eq!(found.differences, Vec::<String>::new());
        assert_eq!(found.unchanged, 2);
        let kept = filled("").replacen("(remove_unused_layers yes)", "", 1);
        assert_eq!(compare(&filled(""), &kept).unwrap().differences.len(), 1);
    }

    /// A via says no to what the setup does not do either, and stays plain.
    #[test]
    fn a_via_is_held_to_the_protection_the_setup_gives() {
        let set = |setup: &str, via: &str| {
            let board = board().replacen("(layers (0", &format!("(setup {setup}) (layers (0"), 1);
            let routed = format!(
                "{}{})",
                board.strip_suffix(')').unwrap(),
                NEW_VIA.replace("(net", &format!("{via} (net"))
            );
            compare(&board, &routed).unwrap().differences.len()
        };
        for (setup, via, differences) in [
            ("", "(tenting (front no) (back no))", 1),
            (
                "(tenting (front no) (back no))",
                "(tenting (front no) (back no))",
                0,
            ),
            ("(tenting front)", "(tenting (back no))", 0),
            ("(tenting front)", "(tenting (front no))", 1),
            ("(capping yes)", "(capping no)", 1),
            ("(capping no)", "(capping no) (filling no)", 0),
            (
                "",
                "(capping no) (filling no) (plugging (front no) (back no))",
                0,
            ),
        ] {
            assert_eq!(set(setup, via), differences, "{setup} {via}");
        }
    }

    #[test]
    fn any_zone_that_holds_copper_is_a_pour() {
        let zone = r#"(zone (net "GND")"#;
        assert!(compared(&board()).has_pours);
        let no_net = board().replace(zone, r#"(zone (net "")"#);
        assert!(compare(&no_net, &no_net).unwrap().has_pours);
        let keepout = board().replace(zone, r#"(zone (net "") (keepout (tracks not_allowed))"#);
        assert!(!compare(&keepout, &keepout).unwrap().has_pours);
    }

    #[test]
    fn a_lock_or_free_mark_that_is_not_carried_is_reported() {
        let found = compared(&with(&format!(
            "{}{}",
            NEW_TRACK.replace("(net", "(locked yes) (net"),
            NEW_VIA.replace("(net", "(free yes) (net")
        )));
        assert_eq!(found.differences, Vec::<String>::new());
        assert_eq!((found.tracks.len(), found.vias.len()), (1, 1));
        assert_eq!(found.not_carried.len(), 2, "{:?}", found.not_carried);
    }

    #[test]
    fn an_unreadable_board_is_named() {
        assert!(matches!(
            compare(&board(), "(kicad_pcb (segment"),
            Err(Unreadable::Routed(_))
        ));
        assert!(matches!(
            compare("(kicad_sch)", &board()),
            Err(Unreadable::Board(_))
        ));
    }
}
