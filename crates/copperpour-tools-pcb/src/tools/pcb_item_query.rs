//! `query_pcb_items`: the footprints, vias, tracks, arcs, zones, texts, text
//! boxes and graphics in a rectangle of the board open in KiCad, by UUID, for
//! `transform_pcb_items` (#653).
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
//!   each widened by half the width plus the 100 nm chord error. The chords
//!   lie within 100 nm of the arc, so it is taken to reach up to about 200 nm
//!   past its copper. KiCad's box of an arc reaches about a full
//!   width past its centreline (1053-1095), and its window selection tests
//!   the box of the three points widened by half the width (2647-2662), which
//!   can miss copper between them.
//! - a zone (cites in this bullet at KiCad 10.0.8), a copper zone, a
//!   graphical one (on no copper layer) or a rule area: its outline and
//!   cutouts as KiCad sends them, never the cached fill. Each ring is read as
//!   `pcb_copper_check` reads one, straight edges and the chords of
//!   `flatten_arc`; every edge of a ring that held an arc is widened by the
//!   chord error, its straight sides too.
//!   `contained`: every edge lies in the region. KiCad's window selection
//!   holds a zone by the box of its outline as KiCad polygonised it
//!   (`ZONE::HitTest`, `pcbnew/zone.cpp:850-852`; the box is the outline's,
//!   `ZONE::GetBoundingBox`, 702-733), which can differ slightly at an arc
//!   from the chords widened by the chord error here.
//!   `intersecting`: the area, the outline less its cutouts, meets the
//!   region: an edge of any ring does, its closing edge too, or the region
//!   lies inside the area, clear of every edge. KiCad's crossing selection
//!   walks one chain of vertices through every ring of every polygon in turn
//!   and tests each with the segment to the next (`ZONE::HitTest`,
//!   `pcbnew/zone.cpp:860-874`; `SHAPE_POLY_SET::CVertex`,
//!   `libs/kimath/src/geometry/shape_poly_set.cpp:163-200, 421-430`). It
//!   tests a ring's own closing edge only when that ring is the whole zone,
//!   and it tests the segments from the last vertex of a ring to the first
//!   of the next, which are no edge of the zone. So a region wholly inside a
//!   zone's area, or crossed only by a closing edge, is listed here and
//!   can be missed there; a region outside the zone crossed only by a
//!   joining segment is taken there, not here. Copperpour lists no zone
//!   for a region wholly inside a cutout. A zone of several outlines meets
//!   the region by any of them. A teardrop zone belongs to the copper it is
//!   built on and is never listed: KiCad rebuilds it for moved copper when it
//!   pushes a commit (`pcbnew/board_commit.cpp:631-633`) and saves no UUID
//!   for it
//!   (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr.cpp:2893-2894`). On a
//!   board with `legacy_teardrops` set, which the writer always writes
//!   (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr.cpp:651`) and the parser
//!   sets for a file older than 20230517 that holds a teardrop
//!   (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr_parser.cpp:1720-1721,
//!   8699-8700`), KiCad does not rebuild teardrops
//!   (`TEARDROP_MANAGER::UpdateTeardrops`,
//!   `pcbnew/teardrop/teardrop.cpp:444-445`) and the query still leaves them
//!   out, a limitation. A zone of a type
//!   KiCad 10.0.8 never sends (`ZONE::Serialize`, `pcbnew/zone.cpp:258-265`)
//!   fails the read. The API sends no zone's lock (`pcbnew/zone.cpp:249-358`);
//!   it is read from the board text, as `transform_pcb_items` reads it, and is
//!   null when the text holds no such zone or does not parse.
//!   `nets` selects copper by its net, `""` for copper on none, so a
//!   graphical zone and a rule area, which are not copper, are left out of
//!   every `nets` filter, `""` too, and their rows carry no `net`, though
//!   KiCad's parser gives a graphical zone the unconnected net
//!   (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr_parser.cpp:8588-8591`).
//! - a graphic (cites in this bullet at KiCad 10.0.8): its own shape widened
//!   by half its stroke width (`EDA_SHAPE::makeEffectiveShapes`,
//!   `common/eda_shape.cpp:1968-2101`). A segment, an arc and a Bézier curve
//!   are their stroke. A rectangle, a rounded rectangle, a circle and a
//!   polygon are their outline stroke and, filled, their area too, so a
//!   region inside an unfilled one does not meet it. KiCad counts a hatched
//!   fill as solid (1972-1975) but its API sends it unfilled
//!   (`common/eda_shape.cpp:221-225`), so a hatch is read from the board text,
//!   as `transform_pcb_items` reads it, and counts as filled here. A polygon
//!   is its outlines alone (2071-2093): `SetPolyShape` fractures a hole into
//!   its outline (`include/eda_shape.h:367-379`), so none arrives. A rounded
//!   rectangle's radius is held to half its shorter side
//!   (`EDA_SHAPE::SetCornerRadius`, `common/eda_shape.cpp:497-511`;
//!   `libs/kimath/src/geometry/roundrect.cpp:60-64`). A ring that held an arc
//!   node or a rounded corner is read as chords and every edge of it is
//!   widened by the chord error, as a zone's ring is. A Bézier curve is
//!   flattened until every chord lies within [`ARC_CHORD_ERROR_NM`] of it,
//!   each chord widened by the same error; KiCad flattens to the board's
//!   maximum error, 5 µm by default (`PCB_SHAPE::getMaxError`,
//!   `pcbnew/pcb_shape.cpp:822-825`; `BOARD_ITEM::GetMaxError`,
//!   `pcbnew/board_item.cpp:172-178`; `pcbnew/board_design_settings.cpp:215`;
//!   `include/base_units.h:119`). `nets` selects a graphic on a copper layer by
//!   its net, `""` for none; a graphic off copper, a text and a text box are
//!   not copper, so every `nets` filter leaves them out, `""` too, and their
//!   rows carry no `net`. KiCad's window selection holds a segment by its two
//!   ends alone and the other shapes by their box, widened by half the stroke
//!   (`EDA_SHAPE::hitTest`, `common/eda_shape.cpp:1560-1752`; the box,
//!   1341-1393); its crossing selection tests the outline of a rectangle or
//!   polygon, the edge of a circle, an arc as the edge of its circle within
//!   the arc's box (a filled arc by its two radii too) and a Bézier curve by
//!   the chords of its stored points, filled or not. A graphic whose geometry
//!   the vendored protocol lacks, an ellipse or elliptical arc of KiCad 11
//!   (#1900), goes by KiCad's box of it, as a text does: exact under
//!   `contained`; under `intersecting` a region in a corner of the box or
//!   inside an unfilled ellipse lists it too. Its row has a null `shape`.
//! - a text and a text box (cites in this bullet at KiCad 10.0.8): KiCad's box
//!   of it, by which KiCad selects both (`PCB_TEXT::TextHitTest`,
//!   `pcbnew/pcb_text.cpp:436-446`; `PCB_TEXTBOX::HitTest`,
//!   `pcbnew/pcb_textbox.cpp:597-607`; `BBM_ITEM_ONLY` only leaves a
//!   footprint's text out, `pcbnew/api/api_handler_pcb.cpp:1358-1361`): the
//!   box of the text turned (`PCB_TEXT::GetBoundingBox`,
//!   `pcbnew/pcb_text.cpp:410-422`), the box of the text box's border
//!   (`common/eda_shape.cpp:1341-1393`). A region holds a turned box exactly
//!   when it holds that box's axis-aligned box, so under `contained` this is
//!   exact; under `intersecting` an oblique text or text box can be listed
//!   for a region in the corner of its box, as KiCad's own crossing selection
//!   lists it.
//!
//! The region is closed: an item that touches its edge from outside meets it.
//! Dimensions, tables, barcodes, reference images, points and the
//! other classes KiCad lists are not listed; when `kinds` is left out, they are
//! counted in `not_covered` by their own KiCad box, so an answer never reads as
//! a complete block when it is not. A board's points (`PCB_POINT`, which
//! KiCad 10.0.8 lists, `pcbnew/api/api_handler_pcb.cpp:713-718`) count as
//! `points`. A KiCad before 10.0.7 declines points, as it declines tables, so
//! the answer names `points` in `unavailable`. Under `contained`, an item
//! counts when its box lies inside the region. Under
//! `intersecting`, it counts when its box meets the region, so an outline drawn
//! around the region counts too. KiCad 10 declines to list generators
//! (measured on 10.0.8); they are named `unavailable` only when the board text
//! holds a `(generated …)` block, a tuning pattern. `complete` speaks for the
//! block: a filter makes it false, and so does a group that is not whole. The
//! board text is read before and after the items, and a change between is a
//! conflict.
//!
//! Groups are not items (cites in this paragraph at KiCad 10.0.8): each row
//! names the group that holds it, read from `Group.items`. An item's `parent`
//! is its container, the board or a footprint, never a group
//! (`pcbnew/pcb_track.cpp:418-419`, `pcbnew/pcb_shape.cpp:95-98`,
//! `pcbnew/pcb_text.cpp:130-133`, `pcbnew/zone.cpp:273-276`,
//! `pcbnew/footprint.cpp:316-317`, `pcbnew/pcb_group.cpp:73-76`), and a
//! group's `items` are its own member set (`pcbnew/pcb_group.cpp:67-71`).
//! KiCad lists only `board->Groups()`
//! (`pcbnew/api/api_handler_pcb.cpp:702-709`), so a tuning pattern, a generator
//! (`pcbnew/generators/pcb_tuning_pattern.h:90`) and so a group
//! (`pcbnew/pcb_generator.h:43`) that the board keeps apart
//! (`pcbnew/board.cpp:1347-1351`), is not among them. KiCad keeps an item in
//! one group and refuses a group inside itself (`common/eda_group.cpp:65-74`;
//! the file parser adds through it, `pcbnew/pcb_io/kicad_sexpr/
//! pcb_io_kicad_sexpr_parser.cpp:1645-1646`), so each walk over the groups stops
//! at a group it has seen. `groups` has an entry for each group that holds a
//! shown row, directly or through the groups inside it: `whole` when every
//! member is a shown row or a group inside it that is whole, else with its
//! `missing` members, which are items; one no list holds, a tuning pattern say,
//! is `unread`. A member's `class` is its `kinds` value when this answer lists
//! the class (`track`), the key `not_covered` uses when it does not
//! (`points`), and null when `unread`. KiCad's selection takes a member's top
//! level group in its place (`PCB_SELECTION_TOOL::FilterCollectorForHierarchy`,
//! `pcbnew/tools/pcb_selection_tool.cpp:4733-4745`), its window selection only a
//! group whose box lies inside (the same file, 1504 and 1534-1535);
//! `expand_groups` lists the rest of that group and each group inside one of
//! those, the region waived and the filters kept; under `limit` the matches
//! come first, the expanded rows after them.

use super::pcb_copper_check::{
    ARC_CHORD_ERROR_NM, Point, flatten_arc, footprint_reference, ring_points,
};
use super::pcb_item_transform::{angle_of, decode_groups, graphic_row, hatched_ids, zone_locked};
use super::pcb_via_positions::snapshot;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{
    BoardAccess, BoardBinding, BoundedList, ToolContext, ToolDef, board_source, get_path,
    invalid_arg, ipc_failure_result, response_limit, with_bound_board_ipc_classified,
};
use copperpour_ipc::IpcEnabledLayers;
use copperpour_ipc::builders::{
    any_type_name, is_copper_layer, layer_name, mm_to_nm, nm_to_mm, try_layer_from_name,
};
use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::proto::kiapi::board::types::{
    Arc, BoardGraphicShape, BoardLayer, BoardText, BoardTextBox, FootprintInstance, Group, Track,
    Via, Zone, ZoneType, zone::Settings as ZoneSettings,
};
use copperpour_ipc::proto::kiapi::common::types::{
    Box2, DocumentSpecifier, GraphicFillType, GraphicShape, KiCadObjectType as Kot, LockedState,
    PolyLine, PolygonWithHoles, Vector2, graphic_shape::Geometry,
    poly_line_node::Geometry as NodeGeometry,
};
use copperpour_sexp::SexpNode;
use copperpour_sexp::geometry::segment_distance;
use prost::Message;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

const FOOTPRINT: &str = "kiapi.board.types.FootprintInstance";
const VIA: &str = "kiapi.board.types.Via";
const TRACK: &str = "kiapi.board.types.Track";
const ARC: &str = "kiapi.board.types.Arc";
const ZONE: &str = "kiapi.board.types.Zone";
const TEXT: &str = "kiapi.board.types.BoardText";
const TEXT_BOX: &str = "kiapi.board.types.BoardTextBox";
const GRAPHIC: &str = "kiapi.board.types.BoardGraphicShape";
/// The kinds this query lists, as `kinds` names them, with their class, in
/// the order of its rows.
const KINDS: [(&str, Kot); 8] = [
    ("footprint", Kot::KotPcbFootprint),
    ("via", Kot::KotPcbVia),
    ("track", Kot::KotPcbTrace),
    ("arc", Kot::KotPcbArc),
    ("zone", Kot::KotPcbZone),
    ("text", Kot::KotPcbText),
    ("text_box", Kot::KotPcbTextbox),
    ("graphic", Kot::KotPcbShape),
];
/// The index of `zones` among the lists of an answer.
const ZONES: usize = 4;
/// The classes `list_board_items_in` would list that this query reads by
/// their own messages.
const LISTED_HERE: [&str; 8] = [
    "footprints",
    "vias",
    "tracks",
    "arcs",
    "zones",
    "text",
    "text_boxes",
    "shapes",
];
const LIMIT: i64 = super::pcb_board_outline::COORDINATE_LIMIT_NM;
/// Most missing members a group names.
const MISSING_SHOWN: usize = 20;

pub(crate) fn tool() -> ToolDef {
    tool!(
        "query_pcb_items",
        "List the footprints, vias, tracks, arcs, zones, texts, text boxes and graphics in a \
         rectangle of the board open in KiCad, by UUID, for transform_pcb_items. region \
         {x_min, y_min, x_max, y_max} mm, edges included; match contained (default: wholly \
         inside) or intersecting (extent meets the region, each row with its relation). A \
         footprint is KiCad's box of it without its text, a via the disc of its largest pad, \
         a track or an arc its copper with its width; an arc whose stored mid lies halfway \
         along its sweep is taken to reach up to about 200 nm past its copper; a zone (kind \
         copper, graphical or rule_area) its outline less its cutouts, never the cached fill \
         (teardrop zones go with their copper, unlisted); a graphic its shape widened by half \
         its stroke, a hatch counting as filled; a text, a text box or a graphic with \
         a null shape (one Copperpour cannot read, as a KiCad 11 ellipse, which \
         transform_pcb_items refuses) KiCad's box of it. Under \
         intersecting, a footprint matches when KiCad's box of it (without text) meets the \
         region, so it can be listed even though none of its copper or graphics lies inside; \
         KiCad's own crossing selection tests each child. An oblique text or text box can be \
         listed for a region in the corner of its box. A region inside a zone's area or a \
         filled graphic meets it, where KiCad's crossing selection can miss it. Filters \
         intersect: kinds, nets (vias, tracks, arcs, copper zones and graphics on a copper \
         layer; a graphical zone, a rule area, a graphic off copper, a text and a text box are \
         left out), layers (any layer the board has; a via by its drill span, a zone by any of \
         its layers), references (footprints); a footprint's pads and graphics are never \
         listed apart from it. crossing_count counts the items that meet the region without \
         lying inside it, a zone around the region among them. Each row names its group; \
         groups lists each, with its missing members by class and reason; expand_groups also \
         lists the rest of each top-level group as expanded rows after the matches. Without \
         kinds, not_covered counts the dimensions, points and other items by their KiCad box: \
         inside the region under contained, meeting it under intersecting. complete is true \
         only with no filter, nothing counted, no class unavailable, no cut by limit and every \
         group whole. The board text is read before and after the items; a change between is \
         a conflict. geometry adds boxes, diameters, spans, widths, fill and polygons. Reads \
         only.",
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
                "kinds": { "type": "array", "items": { "type": "string", "enum": ["footprint", "via", "track", "arc", "zone", "text", "text_box", "graphic"] } },
                "nets": { "type": "array", "items": { "type": "string" } },
                "layers": { "type": "array", "items": { "type": "string" }, "description": "Layers of the board, as F.Cu or F.SilkS" },
                "references": { "type": "array", "items": { "type": "string" } },
                "geometry": { "type": "boolean", "default": false },
                "expand_groups": { "type": "boolean", "default": false, "description": "Also list the other members of each listed row's top-level group, outside the region too, each as expanded with a relation; filters still apply, and limit cuts them after the matches" },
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
pub(super) struct Region {
    pub(super) x_min: i64,
    pub(super) y_min: i64,
    pub(super) x_max: i64,
    pub(super) y_max: i64,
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

    /// The area of a zone's polygons, each its outline less its cutouts. It
    /// is inside when every edge of every ring is, and meets the region when
    /// an edge does or, with none meeting it, the region lies inside an area:
    /// a corner of it is in an outline and in no cutout of it.
    fn against_polygons(&self, polygons: &[Vec<Ring>]) -> Option<Relation> {
        let corner = (self.x_min as f64, self.y_min as f64);
        let (mut inside, mut meets, mut enclosed) = (true, false, false);
        for rings in polygons {
            let mut depth = 0;
            for ring in rings {
                for (a, b, r) in ring.edges() {
                    let edge = self.against_stroke(a, b, r);
                    inside &= edge == Some(Relation::Inside);
                    meets |= edge.is_some();
                }
                depth += usize::from(encloses(&ring.points, corner));
            }
            enclosed |= depth % 2 == 1;
        }
        if inside {
            Some(Relation::Inside)
        } else {
            (meets || enclosed).then_some(Relation::Crossing)
        }
    }

    /// The annulus from radius `inner` to `outer` about `c`. The region holds
    /// it when it holds the outer disc, and meets it when it meets the outer
    /// disc without lying wholly in the hole.
    fn against_annulus(&self, c: Point, inner: f64, outer: f64) -> Option<Relation> {
        let relation = self.against_disc(c, outer)?;
        let (x0, y0, x1, y1) = (
            self.x_min as f64,
            self.y_min as f64,
            self.x_max as f64,
            self.y_max as f64,
        );
        let farthest = (x0 - c.0)
            .abs()
            .max((x1 - c.0).abs())
            .hypot((y0 - c.1).abs().max((y1 - c.1).abs()));
        (farthest >= inner).then_some(relation)
    }

    /// Closed rings of a graphic, each edge widened by `r` and by the chord
    /// error when its ring held an arc; filled, their area too. The rings
    /// are one shape, never one another's hole. The region is convex, so it
    /// holds the shape when it holds every edge, and it meets the area
    /// without meeting an edge only by lying wholly inside it: then its
    /// corner does. A graphic always has a ring.
    fn against_rings(&self, rings: &[Ring], r: f64, filled: bool) -> Option<Relation> {
        let (mut inside, mut meets) = (true, false);
        for ring in rings {
            for (a, b, widen) in ring.edges() {
                let edge = self.against_stroke(a, b, r + widen);
                inside &= edge == Some(Relation::Inside);
                meets |= edge.is_some();
            }
        }
        let corner = (self.x_min as f64, self.y_min as f64);
        if inside {
            Some(Relation::Inside)
        } else if meets || (filled && rings.iter().any(|ring| encloses(&ring.points, corner))) {
            Some(Relation::Crossing)
        } else {
            None
        }
    }
}

/// A closed ring of a zone or of a polygon graphic, as `ring_points` reads it.
/// A ring that held an arc has every edge tested widened by the chord error,
/// the straight ones too.
struct Ring {
    points: Vec<Point>,
    held_arc: bool,
}

impl Ring {
    /// KiCad does not repeat an arc's start and end as point nodes
    /// (`api/proto/common/types/base_types.proto:258-262`); the edge into an
    /// arc's start is a straight one, and the last point joins the first.
    fn of(line: &PolyLine) -> anyhow::Result<Self> {
        let mut held_arc = false;
        let points = ring_points(line, &mut held_arc)?;
        Ok(Self { points, held_arc })
    }

    /// Each edge, the last point joined to the first, with the widening its
    /// test takes. `ring_points` flags a ring, not an edge, so a ring that
    /// held an arc widens its straight sides too.
    fn edges(&self) -> impl Iterator<Item = (Point, Point, f64)> + '_ {
        let count = self.points.len();
        let widen = if self.held_arc {
            ARC_CHORD_ERROR_NM
        } else {
            0.0
        };
        (0..count).map(move |index| (self.points[index], self.points[(index + 1) % count], widen))
    }
}

/// Whether `(x, y)` lies inside the closed `ring`, by a ray towards +x.
fn encloses(ring: &[Point], (x, y): Point) -> bool {
    let mut inside = false;
    let mut previous = ring.last().copied();
    for &(x1, y1) in ring {
        if let Some((x0, y0)) = previous
            && (y1 > y) != (y0 > y)
            && x < (x0 - x1) * (y - y1) / (y0 - y1) + x1
        {
            inside = !inside;
        }
        previous = Some((x1, y1));
    }
    inside
}

/// The points of a cubic Bézier curve, chords no further than
/// [`ARC_CHORD_ERROR_NM`] from it. A chord over a parameter span `d` lies
/// within `d^2 / 8` times the largest second derivative of the curve, which
/// is at most six times `m`, the larger second difference of the control
/// points; `count` chords make `d` one over `count`.
fn flatten_bezier(p: [Point; 4]) -> Vec<Point> {
    let second =
        |a: Point, b: Point, c: Point| (a.0 - 2.0 * b.0 + c.0).hypot(a.1 - 2.0 * b.1 + c.1);
    let m = second(p[0], p[1], p[2]).max(second(p[1], p[2], p[3]));
    let count = ((0.75 * m / ARC_CHORD_ERROR_NM).sqrt().ceil() as usize).max(1);
    (0..=count)
        .map(|index| {
            let (t, u) = (
                index as f64 / count as f64,
                1.0 - index as f64 / count as f64,
            );
            let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            (
                p.iter().zip(w).map(|(p, w)| p.0 * w).sum(),
                p.iter().zip(w).map(|(p, w)| p.1 * w).sum(),
            )
        })
        .collect()
}

/// A rectangle's corner radius, held to half its shorter side as KiCad holds
/// it (`EDA_SHAPE::SetCornerRadius`, `common/eda_shape.cpp:497-511`;
/// `libs/kimath/src/geometry/roundrect.cpp:60-64`, at 10.0.8).
fn held_corner_radius(radius: f64, width: f64, height: f64) -> f64 {
    radius.min(width / 2.0).min(height / 2.0)
}

/// A rectangle's outline as a ring. Its corners are arcs of the held radius,
/// as the chords of `flatten_arc`.
fn rectangle_ring(a: Point, b: Point, radius: f64) -> Ring {
    let (x0, x1, y0, y1) = (a.0.min(b.0), a.0.max(b.0), a.1.min(b.1), a.1.max(b.1));
    let r = held_corner_radius(radius, x1 - x0, y1 - y0);
    if r <= 0.0 {
        let points = vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
        return Ring {
            points,
            held_arc: false,
        };
    }
    // Each corner's arc, from the angle its side ends at, a quarter turn.
    let corners = [
        ((x0 + r, y0 + r), 180.0_f64),
        ((x1 - r, y0 + r), 270.0),
        ((x1 - r, y1 - r), 0.0),
        ((x0 + r, y1 - r), 90.0),
    ];
    let points = corners
        .iter()
        .flat_map(|&((cx, cy), from)| {
            let at = |degrees: f64| {
                let (sin, cos) = degrees.to_radians().sin_cos();
                (cx + r * cos, cy + r * sin)
            };
            flatten_arc(at(from), at(from + 45.0), at(from + 90.0))
        })
        .collect();
    Ring {
        points,
        held_arc: true,
    }
}

/// A graphic's stroke width, and whether its area counts: KiCad's own shape
/// counts a closed one filled when it is filled or hatched, though its API
/// sends a hatch unfilled; `hatch` says the board text gives it one.
fn stroke_of(shape: &GraphicShape, hatch: bool) -> (i64, bool) {
    let attributes = shape.attributes.as_ref();
    let width = attributes
        .and_then(|a| a.stroke.as_ref())
        .and_then(|stroke| stroke.width.as_ref())
        .map_or(0, |width| width.value_nm.max(0));
    let filled = attributes
        .and_then(|a| a.fill.as_ref())
        .is_some_and(|fill| fill.fill_type == GraphicFillType::GftFilled as i32);
    (width, filled || hatch)
}

/// Whether KiCad's message has a shape whose geometry Copperpour cannot test
/// directly, such as a KiCad 11 ellipse or elliptical arc.
fn has_unread_geometry(graphic: &BoardGraphicShape) -> bool {
    graphic.shape.as_ref().is_some_and(|shape| {
        matches!(
            shape.geometry,
            Some(Geometry::Ellipse(_) | Geometry::EllipseArc(_)) | None
        )
    })
}

/// A graphic's own shape, widened by half its stroke, against the region: a
/// segment, an arc and a Bézier curve are their stroke; a circle, rectangle
/// or polygon is its outline stroke alone unless it is filled, and then its
/// area too. Curves are tested as chords, each widened by the chord error.
fn against_graphic(
    region: &Region,
    id: &str,
    shape: &GraphicShape,
    geometry: &Geometry,
    hatch: bool,
) -> anyhow::Result<Option<Relation>> {
    let (width, filled) = stroke_of(shape, hatch);
    let half = width as f64 / 2.0;
    Ok(match geometry {
        Geometry::Segment(s) => region.against_stroke(xy(s.start), xy(s.end), half),
        Geometry::Arc(a) => region.against_arc(xy(a.start), xy(a.mid), xy(a.end), half),
        Geometry::Circle(c) => {
            let (centre, on) = (xy(c.center), xy(c.radius_point));
            let radius = (on.0 - centre.0).hypot(on.1 - centre.1);
            if filled {
                region.against_disc(centre, radius + half)
            } else {
                region.against_annulus(centre, radius - half, radius + half)
            }
        }
        Geometry::Bezier(b) => {
            let curve = flatten_bezier([xy(b.start), xy(b.control1), xy(b.control2), xy(b.end)]);
            // An open chain: every chord, none closing it.
            let (mut inside, mut meets) = (true, false);
            for pair in curve.windows(2) {
                let chord = region.against_stroke(pair[0], pair[1], half + ARC_CHORD_ERROR_NM);
                inside &= chord == Some(Relation::Inside);
                meets |= chord.is_some();
            }
            if inside {
                Some(Relation::Inside)
            } else {
                meets.then_some(Relation::Crossing)
            }
        }
        Geometry::Rectangle(r) => {
            let radius = r.corner_radius.map_or(0.0, |radius| radius.value_nm as f64);
            let ring = rectangle_ring(xy(r.top_left), xy(r.bottom_right), radius);
            region.against_rings(&[ring], half, filled)
        }
        Geometry::Polygon(set) => {
            // The outlines alone: KiCad's shape of a polygon is one shape per
            // outline (`common/eda_shape.cpp:2071-2093`, at 10.0.8), and
            // `SetPolyShape` fractures a hole into its outline
            // (`include/eda_shape.h:367-379`; the API's create calls it,
            // `common/eda_shape.cpp:345`, and so does the boolean routine,
            // `pcbnew/tools/item_modification_routine.cpp:534`), so no hole
            // arrives.
            let rings = set
                .polygons
                .iter()
                .filter_map(|polygon| polygon.outline.as_ref())
                .map(Ring::of)
                .collect::<anyhow::Result<Vec<_>>>()
                .map_err(|error| anyhow::anyhow!("graphic '{id}': {error}"))?;
            anyhow::ensure!(
                rings.iter().any(|ring| !ring.points.is_empty()),
                "KiCad gave graphic '{id}' no geometry"
            );
            region.against_rings(&rings, half, filled)
        }
        Geometry::Ellipse(_) | Geometry::EllipseArc(_) => {
            anyhow::bail!("graphic '{id}': ellipse geometry must be tested against KiCad's box")
        }
    })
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
    expand_groups: bool,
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

pub(super) fn parse_region(args: &Value) -> Refusal<Region> {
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
                ));
            }
        },
    };
    let kinds = strings(args, "kinds")?;
    for (index, kind) in kinds.iter().enumerate() {
        if !KINDS.iter().any(|(name, _)| name == kind) {
            return Err(invalid_arg(
                &format!("kinds[{index}]"),
                "must be footprint, via, track, arc, zone, text, text_box or graphic",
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
                    format!("'{name}' is not a KiCad board layer name"),
                ));
            }
        }
    }
    let references = strings(args, "references")?;
    let geometry = match args.get("geometry") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(invalid_arg("geometry", "must be true or false")),
    };
    let expand_groups = match args.get("expand_groups") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(invalid_arg("expand_groups", "must be true or false")),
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
        expand_groups,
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
    Zone(Box<Zone>),
    Text(Box<BoardText>),
    TextBox(Box<BoardTextBox>),
    Graphic(Box<BoardGraphicShape>),
}

/// What the reads gave, all from one board text.
struct Read {
    contents: String,
    items: BTreeMap<String, Item>,
    /// KiCad's box of every footprint, text and text box, of every graphic
    /// under `geometry` or without a readable one, and of every item of
    /// `not_covered`.
    boxes: BTreeMap<String, Box2>,
    /// Each other item's class, by KIID; `None` when `kinds` was given.
    others: Option<Vec<(String, String)>>,
    /// The board text, parsed once, when a zone row first needs its lock.
    tree: OnceLock<Option<SexpNode>>,
    /// The UUIDs the board text gives a hatch fill, which KiCad's API sends
    /// unfilled; read once, when a graphic row first needs them.
    hatches: OnceLock<Option<BTreeSet<String>>>,
    /// The board's groups, by KIID.
    groups: BTreeMap<String, Group>,
    /// The group that holds each member directly, by the member's KIID.
    holders: BTreeMap<String, String>,
    unavailable: Vec<copperpour_ipc::IpcUnavailableItemClass>,
}

/// Each named layer, refused unless the board has it enabled.
fn layer_of_board(layers: &[BoardLayer], enabled: &IpcEnabledLayers) -> Refusal<()> {
    let board: BTreeSet<i32> = enabled.layers.iter().map(|layer| layer.id).collect();
    for (index, layer) in layers.iter().enumerate() {
        if !board.contains(&(*layer as i32)) {
            let names: Vec<&str> = board
                .iter()
                .filter_map(|id| BoardLayer::try_from(*id).ok().and_then(layer_name))
                .collect();
            return Err(invalid_arg(
                &format!("layers[{index}]"),
                format!(
                    "the board has no layer {}: its layers are {}",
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
        if let Err(refusal) = layer_of_board(&query.layers, &enabled) {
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
            ZONE => {
                let zone = Zone::decode(bytes)?;
                // Built for the copper it joins: see the module doc.
                if zone.r#type == ZoneType::ZtTeardrop as i32 {
                    continue;
                }
                match ZoneType::try_from(zone.r#type) {
                    Ok(ZoneType::ZtCopper | ZoneType::ZtGraphical | ZoneType::ZtRuleArea) => {
                        (zone.id.clone(), Item::Zone(Box::new(zone)))
                    }
                    Ok(other) => anyhow::bail!(
                        "zone '{}' has unsupported KiCad type {}",
                        zone.id.as_ref().map_or("", |id| id.value.as_str()),
                        other.as_str_name()
                    ),
                    Err(_) => anyhow::bail!(
                        "zone '{}' has unknown KiCad type {}",
                        zone.id.as_ref().map_or("", |id| id.value.as_str()),
                        zone.r#type
                    ),
                }
            }
            TEXT => {
                let text = BoardText::decode(bytes)?;
                (text.id.clone(), Item::Text(Box::new(text)))
            }
            TEXT_BOX => {
                let text_box = BoardTextBox::decode(bytes)?;
                (text_box.id.clone(), Item::TextBox(Box::new(text_box)))
            }
            GRAPHIC => {
                let graphic = BoardGraphicShape::decode(bytes)?;
                (graphic.id.clone(), Item::Graphic(Box::new(graphic)))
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
    // A footprint, a text and a text box are held by KiCad's box of them; a
    // graphic by its own shape, its box only for `geometry` or when KiCad's
    // message has no geometry this protocol knows.
    let mut measured: Vec<String> = items
        .iter()
        .filter(|(_, item)| match item {
            Item::Footprint(_) | Item::Text(_) | Item::TextBox(_) => true,
            Item::Graphic(graphic) => query.geometry || has_unread_geometry(graphic),
            _ => false,
        })
        .map(|(id, _)| id.clone())
        .collect();
    let (others, unavailable) = if query.kinds.is_empty() {
        let listed = client.list_board_items_in(document.clone(), &LISTED_HERE)?;
        let others = listed.ids;
        measured.extend(others.iter().map(|(_, id)| id.clone()));
        (Some(others), listed.unavailable)
    } else {
        (None, Vec::new())
    };
    // A missing payload cannot establish that an item is in no group.
    let groups = decode_groups(
        client.get_items_of_types_verified_in(document.clone(), &[Kot::KotPcbGroup])?,
    )?;
    let holders = holders_of(&groups);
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
        tree: OnceLock::new(),
        hatches: OnceLock::new(),
        groups,
        holders,
        unavailable,
    }))
}

impl Read {
    /// A zone's lock is not in KiCad's message: see `zone_locked`. Null when
    /// the board text holds no such zone or does not parse.
    fn tree(&self) -> Option<&SexpNode> {
        self.tree
            .get_or_init(|| copperpour_sexp::parse_sexp(&self.contents).ok())
            .as_ref()
    }

    fn zone_lock(&self, id: &str) -> Value {
        self.tree()
            .and_then(|tree| zone_locked(tree, id))
            .map_or(Value::Null, |locked| json!(locked))
    }

    /// Whether the board text gives graphic `id` a hatch fill, which KiCad's
    /// API sends unfilled. A text that does not parse fails the read, since a
    /// hatch missed would change the answer.
    fn is_hatched(&self, id: &str) -> anyhow::Result<bool> {
        let hatches = self
            .hatches
            .get_or_init(|| self.tree().map(hatched_ids))
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("the board text could not be read"))?;
        Ok(hatches.contains(id))
    }
}

/// The group that holds each member directly. KiCad keeps an item in one
/// group and refuses a group inside itself (`common/eda_group.cpp:65-74`, at
/// 10.0.8); every walk over this map stops at a group it has seen, so it ends
/// on any input.
fn holders_of(groups: &BTreeMap<String, Group>) -> BTreeMap<String, String> {
    let mut holders = BTreeMap::new();
    for (id, group) in groups {
        for member in &group.items {
            holders.insert(member.value.clone(), id.clone());
        }
    }
    holders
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

/// A zone's `polygons` in mm as KiCad sent them, each `{outline, holes}`: a
/// point node as `{x, y}`, an arc node as `{type: "arc", start, mid, end}`.
fn polygons_as_sent(polygons: &[PolygonWithHoles]) -> Value {
    let line = |line: &PolyLine| {
        Value::Array(
            line.nodes
                .iter()
                .filter_map(|node| match node.geometry {
                    Some(NodeGeometry::Point(point)) => Some(mm_point(xy(Some(point)))),
                    Some(NodeGeometry::Arc(arc)) => Some(json!({
                        "type": "arc",
                        "start": mm_point(xy(arc.start)),
                        "mid": mm_point(xy(arc.mid)),
                        "end": mm_point(xy(arc.end)),
                    })),
                    None => None,
                })
                .collect(),
        )
    };
    Value::Array(
        polygons
            .iter()
            .map(|polygon| {
                json!({
                    "outline": polygon.outline.as_ref().map_or(Value::Null, line),
                    "holes": polygon.holes.iter().map(line).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

fn box_json(bounds: &Box2) -> Value {
    let (x0, y0, x1, y1) = box_corners(bounds);
    json!({"x_min": x0 / 1e6, "y_min": y0 / 1e6, "x_max": x1 / 1e6, "y_max": y1 / 1e6})
}

/// One listed row, and where it lies.
struct Row {
    kind: usize,
    key: (String, String),
    /// `None` when the item lies outside the region.
    relation: Option<Relation>,
    /// Listed only because `expand_groups` asked for the rest of its group.
    expanded: bool,
    row: Map<String, Value>,
}

/// An item's kind, as `kinds` names it.
fn kind_name(item: &Item) -> &'static str {
    KINDS[match item {
        Item::Footprint(_) => 0,
        Item::Via(_) => 1,
        Item::Track(_) => 2,
        Item::Arc(_) => 3,
        Item::Zone(_) => 4,
        Item::Text(_) => 5,
        Item::TextBox(_) => 6,
        Item::Graphic(_) => 7,
    }]
    .0
}

fn net_of(net: Option<&copperpour_ipc::proto::kiapi::board::types::Net>) -> &str {
    net.map_or("", |net| net.name.as_str())
}

fn row_of(id: &str, item: &Item, read: &Read, query: &Query) -> anyhow::Result<Option<Row>> {
    let wanted = |kind: &str| query.kinds.is_empty() || query.kinds.iter().any(|k| k == kind);
    let on_net = |name: &str| query.nets.is_empty() || query.nets.iter().any(|net| net == name);
    let on_layer =
        |layer: i32| query.layers.is_empty() || query.layers.iter().any(|l| *l as i32 == layer);
    let mut row = Map::new();
    row.insert("uuid".into(), json!(id));
    row.insert("group".into(), json!(read.holders.get(id)));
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
                json!(
                    footprint
                        .orientation
                        .as_ref()
                        .map_or(0.0, |a| a.value_degrees)
                ),
            );
            row.insert("locked".into(), locked(footprint.locked));
            if query.geometry {
                row.insert("box".into(), box_json(bounds));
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
        Item::Zone(zone) => {
            let rule_area = zone.r#type == ZoneType::ZtRuleArea as i32;
            let copper = zone.r#type == ZoneType::ZtCopper as i32;
            let net = match zone.settings.as_ref() {
                Some(ZoneSettings::CopperSettings(settings)) => net_of(settings.net.as_ref()),
                _ => "",
            };
            // `read` asks KiCad for zones only when `kinds` is left out or names
            // one. Only copper is on a net: any `nets` filter, `""` too, leaves a
            // rule area and a graphical zone out, as it does graphics on no copper.
            if !query.references.is_empty()
                || !(query.nets.is_empty() || (copper && on_net(net)))
                || !(query.layers.is_empty() || zone.layers.iter().any(|layer| on_layer(*layer)))
            {
                return Ok(None);
            }
            let polygons = zone
                .outline
                .as_ref()
                .map_or(&[][..], |set| &set.polygons[..]);
            anyhow::ensure!(
                polygons.iter().any(|polygon| polygon
                    .outline
                    .as_ref()
                    .is_some_and(|line| !line.nodes.is_empty())),
                "zone '{id}' has no outline"
            );
            let rings = polygons
                .iter()
                .map(|polygon| {
                    polygon
                        .outline
                        .iter()
                        .chain(&polygon.holes)
                        .map(Ring::of)
                        .collect::<anyhow::Result<Vec<_>>>()
                })
                .collect::<anyhow::Result<Vec<_>>>()
                .map_err(|error| anyhow::anyhow!("zone '{id}': {error}"))?;
            let kind = if rule_area {
                "rule_area"
            } else if zone.r#type == ZoneType::ZtGraphical as i32 {
                "graphical"
            } else {
                "copper"
            };
            row.insert("kind".into(), json!(kind));
            row.insert("name".into(), json!(zone.name));
            if copper {
                row.insert("net".into(), json!(net));
            }
            row.insert(
                "layers".into(),
                Value::Array(zone.layers.iter().map(|layer| layer_text(*layer)).collect()),
            );
            if query.geometry {
                row.insert("polygons".into(), polygons_as_sent(polygons));
            }
            let relation = query.region.against_polygons(&rings);
            (ZONES, (String::new(), id.to_string()), relation)
        }
        Item::Text(text) => {
            // `read` asks KiCad for texts only when `kinds` is left out or
            // names them. A text is on no net and is no footprint.
            if !query.nets.is_empty() || !query.references.is_empty() || !on_layer(text.layer) {
                return Ok(None);
            }
            let bounds = read
                .boxes
                .get(id)
                .ok_or_else(|| anyhow::anyhow!("KiCad gave no box for text '{id}'"))?;
            let inner = text.text.as_ref();
            row.insert("layer".into(), layer_text(text.layer));
            // As KiCad holds it: a variable is not expanded.
            row.insert("text".into(), json!(inner.map_or("", |t| t.text.as_str())));
            let at = xy(inner.and_then(|t| t.position));
            row.insert("x".into(), json!(at.0 / 1e6));
            row.insert("y".into(), json!(at.1 / 1e6));
            row.insert(
                "rotation".into(),
                json!(angle_of(inner.and_then(|t| t.attributes.as_ref()))),
            );
            row.insert("locked".into(), locked(text.locked));
            if query.geometry {
                row.insert("box".into(), box_json(bounds));
            }
            (
                5,
                (String::new(), id.to_string()),
                query.region.against_box(bounds),
            )
        }
        Item::TextBox(text_box) => {
            if !query.nets.is_empty() || !query.references.is_empty() || !on_layer(text_box.layer) {
                return Ok(None);
            }
            let bounds = read
                .boxes
                .get(id)
                .ok_or_else(|| anyhow::anyhow!("KiCad gave no box for text box '{id}'"))?;
            let inner = text_box.textbox.as_ref();
            row.insert("layer".into(), layer_text(text_box.layer));
            row.insert("text".into(), json!(inner.map_or("", |t| t.text.as_str())));
            row.insert(
                "top_left".into(),
                mm_point(xy(inner.and_then(|t| t.top_left))),
            );
            row.insert(
                "bottom_right".into(),
                mm_point(xy(inner.and_then(|t| t.bottom_right))),
            );
            row.insert(
                "rotation".into(),
                json!(angle_of(inner.and_then(|t| t.attributes.as_ref()))),
            );
            row.insert("locked".into(), locked(text_box.locked));
            if query.geometry {
                row.insert("box".into(), box_json(bounds));
            }
            (
                6,
                (String::new(), id.to_string()),
                query.region.against_box(bounds),
            )
        }
        Item::Graphic(graphic) => {
            let copper = BoardLayer::try_from(graphic.layer).is_ok_and(is_copper_layer);
            let net = net_of(graphic.net.as_ref());
            // `read` asks KiCad for graphics only when `kinds` is left out or
            // names them. Only copper is on a net: a graphic on a copper layer
            // is selected by its net, `""` for none; any `nets` filter, `""` too,
            // leaves a graphic off copper out, and its row carries no `net`.
            if !query.references.is_empty()
                || !(query.nets.is_empty() || (copper && on_net(net)))
                || !on_layer(graphic.layer)
            {
                return Ok(None);
            }
            let shape = graphic
                .shape
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("KiCad gave graphic '{id}' no shape"))?;
            let hatch = read.is_hatched(id)?;
            let kicad_box = || {
                read.boxes
                    .get(id)
                    .ok_or_else(|| anyhow::anyhow!("KiCad gave no box for graphic '{id}'"))
            };
            let relation = match &shape.geometry {
                Some(Geometry::Ellipse(_) | Geometry::EllipseArc(_)) | None => {
                    query.region.against_box(kicad_box()?)
                }
                Some(geometry) => against_graphic(&query.region, id, shape, geometry, hatch)?,
            };
            if let Value::Object(points) = graphic_row(graphic) {
                row.extend(points);
            }
            if copper {
                row.insert("net".into(), json!(net));
            }
            row.insert("layer".into(), layer_text(graphic.layer));
            row.insert("locked".into(), locked(graphic.locked));
            if query.geometry {
                let (width, filled) = stroke_of(shape, hatch);
                row.insert("width".into(), json!(nm_to_mm(width)));
                row.insert("filled".into(), json!(filled));
                match &shape.geometry {
                    Some(Geometry::Rectangle(rectangle)) => {
                        let radius = rectangle.corner_radius.map_or(0, |radius| radius.value_nm);
                        row.insert("corner_radius".into(), json!(nm_to_mm(radius)));
                    }
                    Some(Geometry::Polygon(set)) => {
                        row.insert("polygons".into(), polygons_as_sent(&set.polygons));
                    }
                    _ => {}
                }
                row.insert("box".into(), box_json(kicad_box()?));
            }
            (7, (String::new(), id.to_string()), relation)
        }
    };
    Ok(Some(Row {
        kind,
        key,
        relation,
        expanded: false,
        row,
    }))
}

/// The top level group that holds `id`, if a group does.
fn top_group(holders: &BTreeMap<String, String>, id: &str) -> Option<String> {
    let mut top = holders.get(id)?;
    let mut seen = BTreeSet::from([id, top.as_str()]);
    while let Some(next) = holders.get(top) {
        if !seen.insert(next) {
            break;
        }
        top = next;
    }
    Some(top.clone())
}

/// Each group that holds a shown row, directly or through the groups inside
/// it, and each group inside one of those, by UUID; and whether every one is
/// whole: no member missing and every group inside it whole. A member item
/// that is not shown is missing: `outside` (read, but outside the region, the
/// match or the filters), `cut` (by `limit`), `not_listed` (a class KiCad
/// lists that this answer does not list) or `unread` (in no list this read
/// took, which `kinds` can cause).
fn group_entries(read: &Read, shown: &BTreeSet<&str>, cut: &BTreeSet<&str>) -> (Vec<Value>, bool) {
    let mut listed: BTreeSet<&str> = BTreeSet::new();
    for id in shown {
        let mut up = *id;
        while let Some(group) = read.holders.get(up) {
            if !listed.insert(group) {
                break;
            }
            up = group;
        }
    }
    let mut pending: Vec<&str> = listed.iter().copied().collect();
    while let Some(id) = pending.pop() {
        for member in &read.groups[id].items {
            let member = member.value.as_str();
            if read.groups.contains_key(member) && listed.insert(member) {
                pending.push(member);
            }
        }
    }
    let classes: BTreeMap<&str, &str> = read
        .others
        .iter()
        .flatten()
        .map(|(class, id)| (id.as_str(), class.as_str()))
        .collect();
    let mut missing: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    let mut inner: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for id in &listed {
        let mut members: Vec<&str> = read.groups[*id]
            .items
            .iter()
            .map(|member| member.value.as_str())
            .collect();
        members.sort_unstable();
        let (gone, kept) = (missing.entry(id).or_default(), inner.entry(id).or_default());
        for member in members.into_iter().filter(|member| !shown.contains(member)) {
            let (class, reason) = if read.groups.contains_key(member) {
                kept.push(member);
                continue;
            } else if let Some(item) = read.items.get(member) {
                let reason = if cut.contains(member) {
                    "cut"
                } else {
                    "outside"
                };
                (json!(kind_name(item)), reason)
            } else if let Some(class) = classes.get(member) {
                (json!(class), "not_listed")
            } else {
                (Value::Null, "unread")
            };
            gone.push(json!({"uuid": member, "class": class, "reason": reason}));
        }
    }
    // A group on the path already is taken as whole: its own members decide.
    fn whole<'a>(
        id: &'a str,
        missing: &BTreeMap<&str, Vec<Value>>,
        inner: &BTreeMap<&'a str, Vec<&'a str>>,
        path: &mut BTreeSet<&'a str>,
    ) -> bool {
        if !path.insert(id) {
            return true;
        }
        let whole = missing[id].is_empty()
            && inner[id]
                .iter()
                .all(|member| whole(member, missing, inner, path));
        path.remove(id);
        whole
    }
    let entries: Vec<(&str, bool)> = listed
        .iter()
        .map(|id| (*id, whole(id, &missing, &inner, &mut BTreeSet::new())))
        .collect();
    let all_whole = entries.iter().all(|(_, whole)| *whole);
    let values = entries
        .into_iter()
        .map(|(id, whole)| {
            let group = &read.groups[id];
            let named = BoundedList::new(&missing[id], MISSING_SHOWN);
            json!({
                "uuid": id,
                "name": group.name,
                "locked": locked(group.locked),
                "group": read.holders.get(id),
                "whole": whole,
                "missing_count": named.count,
                "missing_shown": named.shown,
                "missing_truncated": named.truncated,
                "missing": named.items,
            })
        })
        .collect();
    (values, all_whole)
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
        .filter(|row| row.relation == Some(Relation::Crossing))
        .count();
    let (mut rows, rest): (Vec<Row>, Vec<Row>) =
        rows.into_iter().partition(|row| match query.matching {
            Match::Contained => row.relation == Some(Relation::Inside),
            Match::Intersecting => row.relation.is_some(),
        });
    if query.expand_groups {
        // The rest of each listed row's top level group, wherever it lies;
        // the filters have already left out what they exclude.
        let tops: BTreeSet<String> = rows
            .iter()
            .filter_map(|row| top_group(&read.holders, &row.key.1))
            .collect();
        rows.extend(rest.into_iter().filter_map(|mut row| {
            let top = top_group(&read.holders, &row.key.1)?;
            row.expanded = tops.contains(&top);
            row.expanded.then_some(row)
        }));
        // `limit` cuts the expanded rows before any match.
        rows.sort_by(|a, b| (a.expanded, a.kind, &a.key).cmp(&(b.expanded, b.kind, &b.key)));
    }
    let listed = BoundedList::new(&rows, query.limit);
    let mut lists: [Vec<Value>; 8] = Default::default();
    for row in listed.items {
        let mut fields = row.row.clone();
        if row.kind == ZONES {
            fields.insert("locked".into(), read.zone_lock(&row.key.1));
        }
        if row.expanded || query.matching == Match::Intersecting {
            let relation = row.relation.map_or("outside", Relation::as_str);
            fields.insert("relation".into(), json!(relation));
        }
        if row.expanded {
            fields.insert("expanded".into(), json!(true));
        }
        lists[row.kind].push(Value::Object(fields));
    }
    let shown: BTreeSet<&str> = listed.items.iter().map(|row| row.key.1.as_str()).collect();
    let cut: BTreeSet<&str> = rows[listed.shown..]
        .iter()
        .map(|row| row.key.1.as_str())
        .collect();
    let (groups, groups_whole) = group_entries(&read, &shown, &cut);
    let mut held: BTreeMap<&str, usize> = BTreeMap::new();
    for item in read.items.values() {
        if let Item::Footprint(footprint) = item {
            *held.entry(footprint_reference(footprint)).or_default() += 1;
        }
    }
    // A shown reference that another footprint of the board also holds,
    // wherever it lies; an empty reference names nothing.
    let duplicate_references: BTreeSet<&str> = listed
        .items
        .iter()
        .filter(|row| row.kind == 0)
        .map(|row| row.key.0.as_str())
        .filter(|reference| !reference.is_empty())
        .filter(|reference| held.get(reference).is_some_and(|n| *n > 1))
        .collect();
    let not_covered = read.others.as_ref().map(|others| {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for (class, id) in others {
            let Some(bounds) = read.boxes.get(id) else {
                continue;
            };
            let corners = box_corners(bounds);
            let counted = if query.matching == Match::Contained {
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
        && groups_whole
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
        "zones": lists[ZONES],
        "texts": lists[5],
        "text_boxes": lists[6],
        "graphics": lists[7],
        "groups": groups,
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
