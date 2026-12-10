### `query_pcb_items` lists the footprints, vias, tracks and arcs in a rectangle (minor release)

Load `pcb_copper` for the new live-only, read-only `query_pcb_items` tool. Give `board`
and `region` (`{x_min, y_min, x_max, y_max}` in millimetres, edges included). It lists
the footprints, vias, straight tracks and arcs there by UUID, the identities
`transform_pcb_items` takes, in one call. It covers the first two parts of #653; texts,
text boxes, graphics, zones, rule areas and groups are not listed yet.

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
used. Under `intersecting`, a footprint matches when KiCad's box of it (without text)
meets the region, so it can be listed even though none of its copper or graphics lies
inside; KiCad's own crossing selection tests each child. `crossing_count` counts the
listed kinds' items that cross the edge, under either match.

Filters intersect: `kinds` (`footprint`, `via`, `track`, `arc`), `nets` (vias, tracks
and arcs; a footprint has no net), `layers` (copper layers of the board, any other
refused: a track's or an arc's layer, a footprint's side, any layer a via's drill spans)
and `references` (footprints). A footprint's pads, fields and graphics are never listed
apart from it. `duplicate_references` names any shown reference that another footprint
of the board also holds, wherever it lies; use UUIDs for those.

Rows are compact: a footprint's `reference`, `layer`, `x`, `y`, `rotation` and `locked`;
a via's `net`, `x`, `y` and `locked`; a track's `net`, `layer`, `start`, `end` and
`locked`; an arc's `net`, `layer`, `start`, `mid`, `end` and `locked`, in `arcs`.
`geometry: true` adds a footprint's `box`, a via's `diameter`, `drill`, `start_layer`
and `end_layer`, and a track's or an arc's `width`. `limit` (default 200) bounds the
rows: footprints by reference and then UUID, then vias, tracks and arcs, each by UUID,
with `total`, `shown` and `truncated`.

Without `kinds`, `not_covered` counts, by class, the board's other items by their KiCad
box: inside the region under `contained`, as KiCad's window selection holds texts, zones
and graphics other than lines, and meeting it under `intersecting`, which also counts an
outline drawn around the region. A group counts when its box meets the region, under
either match. `unavailable` names any class KiCad would not list. KiCad 10 never lists
generators, so they are named only when the board text holds a `(generated …)` block, a
tuning pattern. With `kinds`, both are `null` and no other class is read. `complete` is
true only when no filter is given, nothing is counted or unavailable, and the list is
not cut. `revision` is a hash of the board's source, path and text. The text is read
before and after the items; a board that changes in between is refused as a `conflict`.
