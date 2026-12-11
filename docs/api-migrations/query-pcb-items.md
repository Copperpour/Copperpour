### `query_pcb_items` lists the footprints, vias, tracks, arcs and zones in a rectangle (minor release)

Load `pcb_copper` for the new live-only, read-only `query_pcb_items` tool. Give `board`
and `region` (`{x_min, y_min, x_max, y_max}` in millimetres, edges included). It lists
the footprints, vias, straight tracks, arcs and zones there by UUID, the identities
`transform_pcb_items` takes, in one call. It covers the first three parts of #653;
texts, text boxes, graphics and groups are not listed yet.

`match` is `contained` (default: wholly inside) or `intersecting` (extent meets the
region; each row then carries `relation`, `inside` or `crossing`). A footprint is
KiCad's bounding box of it without its text, the box by which KiCad's window selection
holds it; a via is the disc of its largest copper pad; a track is its copper, width and
round ends included; an arc is its copper, the arc through its start, mid and end
widened by half its width. An arc is tested as chords, each widened by half its width
plus a 100 nm chord error. For an arc whose stored `mid` lies halfway along its sweep,
the chords lie within 100 nm of it, so it is taken to reach up to about 200 nm past its
copper: an arc that close inside an edge can fail to be `contained`, and one that close
outside it can be `intersecting`. Neither KiCad's own box of an arc, which reaches about
a full width past its centreline, nor the box of its three points widened by half its
width, which KiCad's window selection tests and which can miss copper between them, is
used.

A zone, whether a copper zone, a graphical zone (on no copper layer) or a rule area, is
its outline less its cutouts, never the cached fill. An arc in an outline is read as
chords, and every edge of a ring that held an arc is widened by the 100 nm chord error,
its straight sides too. Under `contained` every edge of the outline lies in the region.
KiCad's window selection holds a zone by the box of its outline as KiCad polygonised it,
which can differ slightly at an arc. Under `intersecting` the area meets the region: an
edge of any ring does, its closing edge too, or the region lies wholly inside the zone's
area, clear of every edge. Copperpour lists no zone for a region wholly inside a
cutout. KiCad's own crossing selection walks one chain of vertices through every ring in
turn and tests each with the segment to the next. It tests a ring's own closing edge only
when that ring is the whole zone, and it tests the segments from the last vertex of a
ring to the first of the next, which are no edge of the zone. So a region wholly inside a
zone's area, or crossed only by a closing edge, is listed here and can be missed
there; a region outside the zone crossed only by a joining segment is taken there, not
here. A zone of several outlines meets the region by any of them. A big pour that covers
the region is `crossing`: under `contained` it is not listed and it counts in
`crossing_count`.

Under `intersecting`, a footprint matches when KiCad's box of it (without text) meets
the region, so it can be listed even though none of its copper or graphics lies inside;
KiCad's own crossing selection tests each child. `crossing_count` counts the listed
kinds' items that meet the region without lying inside it, a zone around the region
among them, under either match.

Filters intersect: `kinds` (`footprint`, `via`, `track`, `arc`, `zone`), `nets` (vias,
tracks, arcs and copper zones; `""` is copper on no net. A footprint has no net, and a
graphical zone or a rule area is not copper, so any `nets` leaves each out, `""` too),
`layers` (copper layers of the board, any other refused: a track's or an arc's layer, a
footprint's side, any layer a via's drill spans, any layer of a zone, so a rule area on
all copper layers matches each) and `references` (footprints; it leaves zones out). A
footprint's pads, fields and graphics are never listed apart from it, nor are the
zones of a footprint, which KiCad's board-level list does not hold. A teardrop zone
belongs to the copper it is built on and is never listed or counted: KiCad rebuilds it
for moved copper when it pushes a commit, and saves no UUID for it. A board KiCad marks
with `legacy_teardrops` (a file older than 20230517 that holds a teardrop is) is not
rebuilt, and the query still leaves its teardrops out, a limitation.
`duplicate_references` names any shown reference that another footprint of the board
also holds, wherever it lies; use UUIDs for those.

Rows are compact: a footprint's `reference`, `layer`, `x`, `y`, `rotation` and `locked`;
a via's `net`, `x`, `y` and `locked`; a track's `net`, `layer`, `start`, `end` and
`locked`; an arc's `net`, `layer`, `start`, `mid`, `end` and `locked`, in `arcs`; a
zone's `kind` (`copper`, `graphical` or `rule_area`), `name`, `net` (copper zones only),
`layers` (all of them) and `locked`, in `zones`. A zone's `locked` is read from the board
text because KiCad's API does not send it. It is `null` when the text holds no such
zone or does not parse. `geometry: true` adds a footprint's
`box`, a via's `diameter`, `drill`, `start_layer` and `end_layer`, a track's or an arc's
`width`, and a zone's `polygons`, each `{outline, holes}`, a path of corners `{x, y}` and
arcs `{type: "arc", start, mid, end}` in mm, as KiCad sent them.
`limit` (default 200) bounds the rows: footprints by reference and then UUID, then vias,
tracks, arcs and zones, each by UUID, with `total`, `shown` and `truncated`.

Without `kinds`, `not_covered` counts, by class, the board's other items by their KiCad
box: inside the region under `contained`, as KiCad's window selection holds texts and
graphics other than lines, and meeting it under `intersecting`, which also counts an
outline drawn around the region. A zone of a type KiCad 10.0.8 never sends fails the
read. A group counts when its box meets the region, under either match. `unavailable`
names any class KiCad would not list. KiCad 10 never lists generators, so they are named
only when the board text holds a `(generated …)` block, a tuning pattern. With `kinds`,
both are `null` and no other class is read.
`complete` is true only when no filter is given, nothing is counted or unavailable, and
the list is not cut. `revision` is a hash of the board's source, path and text. The text
is read before and after the items; a board that changes in between is refused as a
`conflict`.
