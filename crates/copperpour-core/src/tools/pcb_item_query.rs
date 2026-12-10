//! `query_pcb_items`: the footprints, vias, tracks and arcs in a rectangle of
//! the board open in KiCad, by UUID, for `transform_pcb_items` (#653).
//!
//! What an item's extent is, at KiCad 10.0.6:
//! - a footprint: KiCad's box of it without its text (`BBM_ITEM_ONLY`), which
//!   holds its pads, zones, points and graphics, but for dimensions and
//!   drawings on the user layers, and at least 0.25 mm about its anchor; a
//!   footprint with nothing else keeps its text (`FOOTPRINT::GetBoundingBox`,
//!   `pcbnew/footprint.cpp:1725-1881`). KiCad's window selection takes a
//!   footprint as contained by the same box (`FOOTPRINT::HitTest`,
//!   2322-2325); its crossing selection tests each child against the
//!   rectangle, which the API cannot ask, so `intersecting` meets the box.
//! - a via: the disc of its largest copper pad.
//! - a track: the `SHAPE_SEGMENT` of its ends and width
//!   (`PCB_TRACK::GetEffectiveShape`, `pcbnew/pcb_track.cpp:2747-2755`).
//!   KiCad's window selection tests the centreline alone (2572-2580); a
//!   block needs the copper.
//! - an arc: its copper, the arc through start, mid and end with its width
//!   (`PCB_ARC::GetEffectiveShape`, `pcbnew/pcb_track.cpp:2885-2898`, at
//!   10.0.8), as `pcb_copper_check` holds it: the chords of `flatten_arc`,
//!   each widened by half the width plus the 100 nm chord error. For an arc
//!   whose stored mid lies halfway along its sweep, the chords lie within
//!   100 nm of it, so it is taken to reach up to about 200 nm past its
//!   copper. `flatten_arc` keeps an arc whose mid lies within 100 nm of the
//!   line through its ends as three points, so an arc with another point as
//!   its mid can bulge further. KiCad's box of an arc reaches about a full
//!   width past its centreline (1053-1095), and its window selection tests
//!   the box of the three points widened by half the width (2647-2662), which
//!   can miss copper between them.
//!
//! The region is closed: an item that touches its edge from outside meets
//! it. Texts, text boxes, graphics, zones and rule areas, groups and
//! the other classes KiCad lists are not listed; when `kinds` is left out,
//! they are counted in `not_covered` by their own KiCad box, so an answer
//! never reads as a complete block when it is not. Under `contained`, an
//! item counts when its box lies inside the region: KiCad's window selection
//! holds a text, a text box, a zone and a graphic other than a line so
//! (`PCB_TEXT::TextHitTest`, `pcbnew/pcb_text.cpp:426-436`;
//! `PCB_TEXTBOX::HitTest`, `pcbnew/pcb_textbox.cpp:603-613`; `ZONE::HitTest`,
//! `pcbnew/zone.cpp:812-825`; `EDA_SHAPE::hitTest`,
//! `common/eda_shape.cpp:1567-1759`). Under `intersecting`, it counts when
//! its box meets the region, so an outline drawn around the region counts
//! too. A group counts whenever its box meets the region, under either
//! match, as its membership is not reported. KiCad 10 declines to list
//! generators (measured on 10.0.8); they are named `unavailable` only when
//! the board text holds a `(generated …)` block, a tuning pattern. `complete`
//! speaks for the block: a filter makes it false. The board text is read
//! before and after the items, and a change between is a conflict.

use super::pcb_copper_check::{flatten_arc, footprint_reference, ARC_CHORD_ERROR_NM};
use super::pcb_item_transform::{group_id, read_groups};
use super::pcb_via_positions::snapshot;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{
    board_source, get_path, invalid_arg, ipc_failure_result, response_limit,
    with_bound_board_ipc_classified, BoardAccess, BoardBinding, BoundedList, ToolContext, ToolDef,
};
use copperpour_ipc::builders::{
    any_type_name, layer_name, mm_to_nm, nm_to_mm, try_layer_from_name,
};
use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::gen::kiapi::board::types::{Arc, BoardLayer, FootprintInstance, Track, Via};
use copperpour_ipc::gen::kiapi::common::types::{
    Box2, DocumentSpecifier, KiCadObjectType as Kot, LockedState, Vector2,
};
use copperpour_ipc::IpcEnabledLayers;
use copperpour_sexp::geometry::segment_distance;
use prost::Message;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const FOOTPRINT: &str = "kiapi.board.types.FootprintInstance";
const VIA: &str = "kiapi.board.types.Via";
const TRACK: &str = "kiapi.board.types.Track";
const ARC: &str = "kiapi.board.types.Arc";
/// The kinds this query lists, as `kinds` names them, with their class.
const KINDS: [(&str, Kot); 4] = [
    ("footprint", Kot::KotPcbFootprint),
    ("via", Kot::KotPcbVia),
    ("track", Kot::KotPcbTrace),
    ("arc", Kot::KotPcbArc),
];
/// The classes `list_board_items_in` would list that this query reads by
/// their own messages.
const LISTED_HERE: [&str; 4] = ["footprints", "vias", "tracks", "arcs"];
const LIMIT: i64 = super::pcb_board_outline::COORDINATE_LIMIT_NM;

pub(crate) fn tool() -> ToolDef {
    tool!(
        "query_pcb_items",
        "List the footprints, vias, tracks and arcs in a rectangle of the board open in \
         KiCad, by UUID, for transform_pcb_items. region {x_min, y_min, x_max, y_max} mm, \
         edges included; match contained (default: wholly inside) or intersecting (extent \
         meets the region, each row with its relation). A footprint is KiCad's box of it \
         without its text, a via the disc of its largest pad, a track or an arc its copper \
         with its width; an arc whose stored mid lies halfway along its sweep is taken to \
         reach up to about 200 nm past its copper. Under \
         intersecting, a footprint matches when KiCad's box of it (without text) meets the \
         region, so it can be listed even though none of its copper or graphics lies inside; \
         KiCad's own crossing selection tests each child. Filters intersect: kinds, nets \
         (vias, tracks and arcs), layers (the board's copper layers; a via by its drill \
         span), references (footprints); a footprint's pads and graphics are never listed \
         apart from it. crossing_count counts the items that cross the edge. Without kinds, \
         not_covered counts the texts, graphics, zones, groups and other items by their \
         KiCad box: inside the region under contained, meeting it under intersecting, and a \
         group meeting it under either. complete is true only with no filter, nothing \
         counted, no class unavailable and no cut by limit. The board text is read before and \
         after the items; a change between is a conflict. geometry adds boxes, diameters, \
         spans and widths. Reads only.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to the .kicad_pcb open in KiCad" },
                "region": {
                    "type": "object",
                    "description": "The rectangle, in mm",
                    "properties": {
                        "x_min": { "type": "number" },
                        "y_min": { "type": "number" },
                        "x_max": { "type": "number" },
                        "y_max": { "type": "number" }
                    },
                    "required": ["x_min", "y_min", "x_max", "y_max"]
                },
                "match": { "type": "string", "enum": ["contained", "intersecting"], "default": "contained" },
                "kinds": { "type": "array", "items": { "type": "string", "enum": ["footprint", "via", "track", "arc"] } },
                "nets": { "type": "array", "items": { "type": "string" } },
                "layers": { "type": "array", "items": { "type": "string" }, "description": "Copper layers of the board, as F.Cu" },
                "references": { "type": "array", "items": { "type": "string" } },
                "geometry": { "type": "boolean", "default": false },
                "limit": { "type": "integer", "minimum": 0, "description": "Most items listed (default 200)" }
            },
            "required": ["board", "region"]
        }),
        |args, ctx| async move { handle_query_pcb_items(args, ctx).await }
    )
    .with_board_access(BoardAccess::LiveOnly)
}

type Refusal<T> = Result<T, CallToolResult>;

/// A closed rectangle in nanometres.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Region {
    x_min: i64,
    y_min: i64,
    x_max: i64,
    y_max: i64,
}

/// How an item lies against the region, when it meets it at all.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Relation {
    Inside,
    Crossing,
}

impl Relation {
    fn as_str(self) -> &'static str {
        match self {
            Self::Inside => "inside",
            Self::Crossing => "crossing",
        }
    }
}

impl Region {
    fn holds(&self, (x0, y0, x1, y1): (f64, f64, f64, f64)) -> bool {
        x0 >= self.x_min as f64
            && y0 >= self.y_min as f64
            && x1 <= self.x_max as f64
            && y1 <= self.y_max as f64
    }

    fn meets(&self, (x0, y0, x1, y1): (f64, f64, f64, f64)) -> bool {
        x0 <= self.x_max as f64
            && y0 <= self.y_max as f64
            && x1 >= self.x_min as f64
            && y1 >= self.y_min as f64
    }

    /// How far `p` lies from the region; zero within it.
    fn distance(&self, (x, y): (f64, f64)) -> f64 {
        let dx = (self.x_min as f64 - x).max(x - self.x_max as f64).max(0.0);
        let dy = (self.y_min as f64 - y).max(y - self.y_max as f64).max(0.0);
        dx.hypot(dy)
    }

    fn edges(&self) -> [((f64, f64), (f64, f64)); 4] {
        let (x0, y0, x1, y1) = (
            self.x_min as f64,
            self.y_min as f64,
            self.x_max as f64,
            self.y_max as f64,
        );
        [
            ((x0, y0), (x1, y0)),
            ((x1, y0), (x1, y1)),
            ((x1, y1), (x0, y1)),
            ((x0, y1), (x0, y0)),
        ]
    }

    /// A box, as KiCad sends it.
    fn against_box(&self, bounds: &Box2) -> Option<Relation> {
        let corners = box_corners(bounds);
        if self.holds(corners) {
            Some(Relation::Inside)
        } else if self.meets(corners) {
            Some(Relation::Crossing)
        } else {
            None
        }
    }

    /// A disc of radius `r` about `c`.
    fn against_disc(&self, (x, y): (f64, f64), r: f64) -> Option<Relation> {
        if self.holds((x - r, y - r, x + r, y + r)) {
            Some(Relation::Inside)
        } else if self.distance((x, y)) <= r {
            Some(Relation::Crossing)
        } else {
            None
        }
    }

    /// An arc from `start` through `mid` to `end` widened by `r`, as chords
    /// widened by the chord error too, so they cover all its copper.
    fn against_arc(
        &self,
        start: (f64, f64),
        mid: (f64, f64),
        end: (f64, f64),
        r: f64,
    ) -> Option<Relation> {
        let (mut inside, mut meets) = (true, false);
        for pair in flatten_arc(start, mid, end).windows(2) {
            let chord = self.against_stroke(pair[0], pair[1], r + ARC_CHORD_ERROR_NM);
            inside &= chord == Some(Relation::Inside);
            meets |= chord.is_some();
        }
        if inside {
            Some(Relation::Inside)
        } else {
            meets.then_some(Relation::Crossing)
        }
    }

    /// A segment from `a` to `b` widened by `r` on every side, round ends.
    /// The region is convex, so it holds the shape when it holds both end
    /// discs; the shape meets it when an end lies within it or the
    /// centreline comes within `r` of an edge.
    fn against_stroke(&self, a: (f64, f64), b: (f64, f64), r: f64) -> Option<Relation> {
        let held = |(x, y): (f64, f64)| self.holds((x - r, y - r, x + r, y + r));
        if held(a) && held(b) {
            return Some(Relation::Inside);
        }
        let meets = self.distance(a) == 0.0
            || self.distance(b) == 0.0
            || self
                .edges()
                .iter()
                .any(|&(p, q)| segment_distance(a, b, p, q) <= r);
        meets.then_some(Relation::Crossing)
    }
}

fn box_corners(bounds: &Box2) -> (f64, f64, f64, f64) {
    let position = bounds.position.unwrap_or_default();
    let size = bounds.size.unwrap_or_default();
    (
        position.x_nm as f64,
        position.y_nm as f64,
        (position.x_nm + size.x_nm) as f64,
        (position.y_nm + size.y_nm) as f64,
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Match {
    Contained,
    Intersecting,
}

struct Query {
    region: Region,
    matching: Match,
    kinds: Vec<String>,
    nets: Vec<String>,
    layers: Vec<BoardLayer>,
    references: Vec<String>,
    geometry: bool,
    limit: usize,
}

/// An optional list of strings.
fn strings(args: &Value, field: &str) -> Refusal<Vec<String>> {
    match args.get(field) {
        None => Ok(Vec::new()),
        Some(Value::Array(values)) => values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                value
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| invalid_arg(&format!("{field}[{index}]"), "must be a string"))
            })
            .collect(),
        Some(_) => Err(invalid_arg(field, "must be an array of strings")),
    }
}

fn parse_region(args: &Value) -> Refusal<Region> {
    let Some(region) = args.get("region").and_then(Value::as_object) else {
        return Err(invalid_arg(
            "region",
            "must be an object {x_min, y_min, x_max, y_max} in mm",
        ));
    };
    let mut nm = [0_i64; 4];
    for (slot, key) in nm.iter_mut().zip(["x_min", "y_min", "x_max", "y_max"]) {
        let field = format!("region.{key}");
        let Some(mm) = region.get(key).and_then(Value::as_f64) else {
            return Err(invalid_arg(&field, "must be a number of mm"));
        };
        let value = mm * 1_000_000.0;
        if !value.is_finite() || value.abs() > LIMIT as f64 {
            return Err(invalid_arg(
                &field,
                "is outside KiCad's board coordinate range",
            ));
        }
        *slot = mm_to_nm(mm);
    }
    let [x_min, y_min, x_max, y_max] = nm;
    if x_min >= x_max {
        return Err(invalid_arg("region", "x_min must be less than x_max"));
    }
    if y_min >= y_max {
        return Err(invalid_arg("region", "y_min must be less than y_max"));
    }
    Ok(Region {
        x_min,
        y_min,
        x_max,
        y_max,
    })
}

fn parse(args: &Value) -> Refusal<Query> {
    let region = parse_region(args)?;
    let matching = match args.get("match") {
        None => Match::Contained,
        Some(value) => match value.as_str() {
            Some("contained") => Match::Contained,
            Some("intersecting") => Match::Intersecting,
            _ => {
                return Err(invalid_arg(
                    "match",
                    "must be 'contained' or 'intersecting'",
                ))
            }
        },
    };
    let kinds = strings(args, "kinds")?;
    for (index, kind) in kinds.iter().enumerate() {
        if !KINDS.iter().any(|(name, _)| name == kind) {
            return Err(invalid_arg(
                &format!("kinds[{index}]"),
                "must be footprint, via, track or arc",
            ));
        }
    }
    let nets = strings(args, "nets")?;
    let mut layers = Vec::new();
    for (index, name) in strings(args, "layers")?.iter().enumerate() {
        match try_layer_from_name(name) {
            Ok(layer) => layers.push(layer),
            Err(_) => {
                return Err(invalid_arg(
                    &format!("layers[{index}]"),
                    &format!("'{name}' is not a KiCad board layer name"),
                ))
            }
        }
    }
    let references = strings(args, "references")?;
    let geometry = match args.get("geometry") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(invalid_arg("geometry", "must be true or false")),
    };
    let limit = response_limit(args, 200)?;
    Ok(Query {
        region,
        matching,
        kinds,
        nets,
        layers,
        references,
        geometry,
        limit,
    })
}

async fn handle_query_pcb_items(args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    let path = get_path(args, "board")?;
    let query = match parse(args) {
        Ok(query) => query,
        Err(refusal) => return Ok(refusal),
    };
    let board = path.clone();
    let outcome = with_bound_board_ipc_classified(ctx, &path, move |client, document| {
        Ok(match read(client, &document, &board, &query)? {
            Ok(read) => CallToolResult::json(&answer(&board, &query, read)?),
            Err(refusal) => refusal,
        })
    })
    .await?;
    Ok(match outcome {
        Ok(BoardBinding::Bound(result)) => result,
        Ok(BoardBinding::Unserved { absence, message }) => {
            crate::tools::ipc_unserved_result(absence, &message)
        }
        Err(failure) => ipc_failure_result(failure),
    })
}

/// One board item this query lists.
enum Item {
    Footprint(Box<FootprintInstance>),
    Via(Box<Via>),
    Track(Track),
    Arc(Arc),
}

/// What the reads gave, all from one board text.
struct Read {
    contents: String,
    items: BTreeMap<String, Item>,
    /// KiCad's box of every footprint and of every item of `not_covered`.
    boxes: BTreeMap<String, Box2>,
    /// Each other item's class, by KIID; `None` when `kinds` was given.
    others: Option<Vec<(String, String)>>,
    unavailable: Vec<copperpour_ipc::IpcUnavailableItemClass>,
}

/// Each named layer, refused unless it is a copper layer the board has.
/// `BL_F_Cu`, `BL_In1_Cu` … `BL_In30_Cu`, `BL_B_Cu` are contiguous in
/// `board_types.proto` (3 to 34).
fn copper_of_board(layers: &[BoardLayer], enabled: &IpcEnabledLayers) -> Refusal<()> {
    let copper = BoardLayer::BlFCu as i32..=BoardLayer::BlBCu as i32;
    let board: BTreeSet<i32> = enabled
        .layers
        .iter()
        .map(|layer| layer.id)
        .filter(|id| copper.contains(id))
        .collect();
    for (index, layer) in layers.iter().enumerate() {
        if !board.contains(&(*layer as i32)) {
            let names: Vec<&str> = board
                .iter()
                .filter_map(|id| BoardLayer::try_from(*id).ok().and_then(layer_name))
                .collect();
            return Err(invalid_arg(
                &format!("layers[{index}]"),
                &format!(
                    "the board has no copper layer {}: its copper layers are {}",
                    layer_name(*layer).unwrap_or_default(),
                    names.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

fn read(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    board: &Path,
    query: &Query,
) -> anyhow::Result<Refusal<Read>> {
    let contents = snapshot(client, document)?;
    if !query.layers.is_empty() {
        let enabled = client.get_enabled_layers_in(document.clone())?;
        if let Err(refusal) = copper_of_board(&query.layers, &enabled) {
            return Ok(Err(refusal));
        }
    }
    let classes: Vec<Kot> = KINDS
        .iter()
        .filter(|(name, _)| query.kinds.is_empty() || query.kinds.iter().any(|k| k == name))
        .map(|&(_, class)| class)
        .collect();
    let mut items = BTreeMap::new();
    for any in client.get_items_of_types_in(document.clone(), &classes)? {
        let bytes = any.value.as_slice();
        let (id, item) = match any_type_name(&any) {
            FOOTPRINT => {
                let footprint = FootprintInstance::decode(bytes)?;
                (footprint.id.clone(), Item::Footprint(Box::new(footprint)))
            }
            VIA => {
                let via = Via::decode(bytes)?;
                (via.id.clone(), Item::Via(Box::new(via)))
            }
            TRACK => {
                let track = Track::decode(bytes)?;
                (track.id.clone(), Item::Track(track))
            }
            ARC => {
                let arc = Arc::decode(bytes)?;
                (arc.id.clone(), Item::Arc(arc))
            }
            other => anyhow::bail!("KiCad listed an unrequested {other}"),
        };
        let id = id.map(|id| id.value).unwrap_or_default();
        anyhow::ensure!(!id.is_empty(), "KiCad listed an item without a UUID");
        anyhow::ensure!(
            items.insert(id.clone(), item).is_none(),
            "UUID '{id}' listed twice"
        );
    }
    let mut measured: Vec<String> = items
        .iter()
        .filter(|(_, item)| matches!(item, Item::Footprint(_)))
        .map(|(id, _)| id.clone())
        .collect();
    let (others, unavailable) = if query.kinds.is_empty() {
        let listed = client.list_board_items_in(document.clone(), &LISTED_HERE)?;
        let mut others = listed.ids;
        others.extend(
            read_groups(client, document)?
                .values()
                .map(|group| ("groups".to_string(), group_id(group))),
        );
        measured.extend(others.iter().map(|(_, id)| id.clone()));
        (Some(others), listed.unavailable)
    } else {
        (None, Vec::new())
    };
    let boxes = client.get_item_boxes_in(document.clone(), &measured)?;
    if snapshot(client, document)? != contents {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![board.display().to_string()],
            },
            "KiCad's board changed while its items were read; nothing was listed. Query again.",
        )));
    }
    Ok(Ok(Read {
        contents,
        items,
        boxes,
        others,
        unavailable,
    }))
}

fn xy(p: Option<Vector2>) -> (f64, f64) {
    let p = p.unwrap_or_default();
    (p.x_nm as f64, p.y_nm as f64)
}

fn mm_point((x, y): (f64, f64)) -> Value {
    json!({"x": x / 1_000_000.0, "y": y / 1_000_000.0})
}

fn locked(state: i32) -> Value {
    match LockedState::try_from(state) {
        Ok(LockedState::LsLocked) => json!(true),
        Ok(LockedState::LsUnlocked) => json!(false),
        _ => Value::Null,
    }
}

fn layer_text(layer: i32) -> Value {
    BoardLayer::try_from(layer)
        .ok()
        .and_then(layer_name)
        .map_or(Value::Null, |name| json!(name))
}

/// The diameter of a via's largest copper pad, and the first and last
/// copper layers its drill spans.
fn via_shape(via: &Via, id: &str) -> anyhow::Result<(i64, i32, i32)> {
    let stack = via.pad_stack.as_ref();
    let diameter = stack
        .into_iter()
        .flat_map(|stack| &stack.copper_layers)
        .filter_map(|layer| layer.size.as_ref())
        .map(|size| size.x_nm.max(size.y_nm))
        .max()
        .ok_or_else(|| anyhow::anyhow!("via '{id}' has no copper pad"))?;
    let drill = stack
        .and_then(|stack| stack.drill.as_ref())
        .ok_or_else(|| anyhow::anyhow!("via '{id}' has no drill"))?;
    Ok((diameter, drill.start_layer, drill.end_layer))
}

/// One listed row, and where it lies.
struct Row {
    kind: usize,
    key: (String, String),
    relation: Relation,
    row: Map<String, Value>,
}

fn net_of(net: Option<&copperpour_ipc::gen::kiapi::board::types::Net>) -> &str {
    net.map_or("", |net| net.name.as_str())
}

fn row_of(id: &str, item: &Item, read: &Read, query: &Query) -> anyhow::Result<Option<Row>> {
    let wanted = |kind: &str| query.kinds.is_empty() || query.kinds.iter().any(|k| k == kind);
    let on_net = |name: &str| query.nets.is_empty() || query.nets.iter().any(|net| net == name);
    let on_layer =
        |layer: i32| query.layers.is_empty() || query.layers.iter().any(|l| *l as i32 == layer);
    let mut row = Map::new();
    row.insert("uuid".into(), json!(id));
    let (kind, key, relation) = match item {
        Item::Footprint(footprint) => {
            let reference = footprint_reference(footprint);
            if !wanted("footprint")
                || !query.nets.is_empty()
                || !on_layer(footprint.layer)
                || !(query.references.is_empty() || query.references.iter().any(|r| r == reference))
            {
                return Ok(None);
            }
            let bounds = read
                .boxes
                .get(id)
                .ok_or_else(|| anyhow::anyhow!("KiCad gave no box for footprint '{id}'"))?;
            let (x, y) = xy(footprint.position);
            row.insert("reference".into(), json!(reference));
            row.insert("layer".into(), layer_text(footprint.layer));
            row.insert("x".into(), json!(nm_to_mm(x as i64)));
            row.insert("y".into(), json!(nm_to_mm(y as i64)));
            row.insert(
                "rotation".into(),
                json!(footprint
                    .orientation
                    .as_ref()
                    .map_or(0.0, |a| a.value_degrees)),
            );
            row.insert("locked".into(), locked(footprint.locked));
            if query.geometry {
                let (x0, y0, x1, y1) = box_corners(bounds);
                row.insert(
                    "box".into(),
                    json!({"x_min": x0 / 1e6, "y_min": y0 / 1e6, "x_max": x1 / 1e6, "y_max": y1 / 1e6}),
                );
            }
            (
                0,
                (reference.to_string(), id.to_string()),
                query.region.against_box(bounds),
            )
        }
        Item::Via(via) => {
            let net = net_of(via.net.as_ref());
            let (diameter, start, end) = via_shape(via, id)?;
            let spans = |layer: &BoardLayer| {
                let layer = *layer as i32;
                start.min(end) <= layer && layer <= start.max(end)
            };
            if !wanted("via")
                || !query.references.is_empty()
                || !on_net(net)
                || !(query.layers.is_empty() || query.layers.iter().any(spans))
            {
                return Ok(None);
            }
            let centre = xy(via.position);
            row.insert("net".into(), json!(net));
            row.insert("x".into(), json!(centre.0 / 1e6));
            row.insert("y".into(), json!(centre.1 / 1e6));
            row.insert("locked".into(), locked(via.locked));
            if query.geometry {
                let drill = via.pad_stack.as_ref().and_then(|s| s.drill.as_ref());
                let hole = drill
                    .and_then(|d| d.diameter.as_ref())
                    .map(|d| d.x_nm.max(d.y_nm));
                row.insert("diameter".into(), json!(nm_to_mm(diameter)));
                row.insert("drill".into(), json!(hole.map(nm_to_mm)));
                row.insert("start_layer".into(), layer_text(start));
                row.insert("end_layer".into(), layer_text(end));
            }
            let relation = query.region.against_disc(centre, diameter as f64 / 2.0);
            (1, (String::new(), id.to_string()), relation)
        }
        Item::Track(track) => {
            let net = net_of(track.net.as_ref());
            if !wanted("track")
                || !query.references.is_empty()
                || !on_net(net)
                || !on_layer(track.layer)
            {
                return Ok(None);
            }
            let (a, b) = (xy(track.start), xy(track.end));
            let width = track.width.as_ref().map_or(0, |w| w.value_nm);
            row.insert("net".into(), json!(net));
            row.insert("layer".into(), layer_text(track.layer));
            row.insert("start".into(), mm_point(a));
            row.insert("end".into(), mm_point(b));
            row.insert("locked".into(), locked(track.locked));
            if query.geometry {
                row.insert("width".into(), json!(nm_to_mm(width)));
            }
            let relation = query.region.against_stroke(a, b, width as f64 / 2.0);
            (2, (String::new(), id.to_string()), relation)
        }
        Item::Arc(arc) => {
            let net = net_of(arc.net.as_ref());
            // `read` asks KiCad for arcs only when `kinds` is left out or
            // names them.
            if !query.references.is_empty() || !on_net(net) || !on_layer(arc.layer) {
                return Ok(None);
            }
            let (a, m, b) = (xy(arc.start), xy(arc.mid), xy(arc.end));
            let width = arc.width.as_ref().map_or(0, |w| w.value_nm);
            row.insert("net".into(), json!(net));
            row.insert("layer".into(), layer_text(arc.layer));
            row.insert("start".into(), mm_point(a));
            row.insert("mid".into(), mm_point(m));
            row.insert("end".into(), mm_point(b));
            row.insert("locked".into(), locked(arc.locked));
            if query.geometry {
                row.insert("width".into(), json!(nm_to_mm(width)));
            }
            let relation = query.region.against_arc(a, m, b, width as f64 / 2.0);
            (3, (String::new(), id.to_string()), relation)
        }
    };
    Ok(relation.map(|relation| Row {
        kind,
        key,
        relation,
        row,
    }))
}

fn answer(board: &Path, query: &Query, read: Read) -> anyhow::Result<Value> {
    let mut rows = Vec::new();
    for (id, item) in &read.items {
        if let Some(row) = row_of(id, item, &read, query)? {
            rows.push(row);
        }
    }
    rows.sort_by(|a, b| (a.kind, &a.key).cmp(&(b.kind, &b.key)));
    let crossing_count = rows
        .iter()
        .filter(|row| row.relation == Relation::Crossing)
        .count();
    if query.matching == Match::Contained {
        rows.retain(|row| row.relation == Relation::Inside);
    }
    let listed = BoundedList::new(&rows, query.limit);
    let mut lists: [Vec<Value>; 4] = Default::default();
    for row in listed.items {
        let mut fields = row.row.clone();
        if query.matching == Match::Intersecting {
            fields.insert("relation".into(), json!(row.relation.as_str()));
        }
        lists[row.kind].push(Value::Object(fields));
    }
    let mut held: BTreeMap<&str, usize> = BTreeMap::new();
    for item in read.items.values() {
        if let Item::Footprint(footprint) = item {
            *held.entry(footprint_reference(footprint)).or_default() += 1;
        }
    }
    // A shown reference that another footprint of the board also holds,
    // wherever it lies; an empty reference names nothing.
    let mut duplicate_references: Vec<&str> = listed
        .items
        .iter()
        .filter(|row| row.kind == 0)
        .map(|row| row.key.0.as_str())
        .filter(|reference| !reference.is_empty())
        .filter(|reference| held.get(reference).is_some_and(|n| *n > 1))
        .collect();
    duplicate_references.dedup();
    let not_covered = read.others.as_ref().map(|others| {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for (class, id) in others {
            let Some(bounds) = read.boxes.get(id) else {
                continue;
            };
            let corners = box_corners(bounds);
            let counted = if query.matching == Match::Contained && class != "groups" {
                query.region.holds(corners)
            } else {
                query.region.meets(corners)
            };
            if counted {
                *counts.entry(class.as_str()).or_default() += 1;
            }
        }
        counts
    });
    // KiCad 10 declines to list generators. A tuning pattern is a
    // `(generated …)` block of the board text, where `transform_pcb_items`
    // reads them too, so a board text without one holds none to miss.
    let unavailable: Vec<_> = read
        .unavailable
        .iter()
        .filter(|class| class.class != "generators" || read.contents.contains("(generated"))
        .collect();
    // The block, whole: no filter left an item out (`not_covered` is `None`
    // under `kinds`), nothing else lies there, and nothing was cut.
    let unfiltered =
        query.nets.is_empty() && query.layers.is_empty() && query.references.is_empty();
    let complete = unfiltered
        && !listed.truncated
        && unavailable.is_empty()
        && not_covered.as_ref().is_some_and(BTreeMap::is_empty);
    let mut body = json!({
        "board": board.display().to_string(),
        "source": board_source::FROM_IPC,
        "revision": super::pcb_board_zones::revision(board, board_source::FROM_IPC, &read.contents)?,
        "total": listed.count,
        "shown": listed.shown,
        "truncated": listed.truncated,
        "complete": complete,
        "crossing_count": crossing_count,
        "footprints": lists[0],
        "vias": lists[1],
        "tracks": lists[2],
        "arcs": lists[3],
        "duplicate_references": duplicate_references,
        "not_covered": not_covered,
        "unavailable": read.others.as_ref().map(|_| {
            unavailable
                .iter()
                .copied()
                .map(super::pcb_board::unavailable_item_class)
                .collect::<Vec<_>>()
        }),
    });
    body["source_evidence"] = board_source::live_evidence();
    Ok(body)
}

#[cfg(test)]
#[path = "pcb_item_query_tests.rs"]
mod tests;
