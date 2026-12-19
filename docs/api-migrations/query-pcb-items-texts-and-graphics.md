### `query_pcb_items` lists texts, text boxes and graphics (minor release)

`kinds` takes `text`, `text_box` and `graphic`. Without `kinds`, the board's texts, text
boxes and graphics in the region are listed by UUID, in `texts`, `text_boxes` and
`graphics` after the zones, where they were counted in `not_covered` as `text`,
`text_boxes` and `shapes`. Read those lists instead of the counts. Board points are now
counted in `not_covered` as `points`, so an answer with a board point in the region is no
longer `complete`. KiCad before 10.0.7 declines to list points, as it declines tables,
and the answer names `points` in `unavailable`.

A graphic is its own shape widened by half its stroke width: a line, an arc and a Bézier
curve are their stroke; a rectangle, a rounded rectangle, a circle and a polygon are
their outline stroke and, when filled, their area too, so a region inside an unfilled
one does not meet it. A hatched fill counts as filled: KiCad's own shape treats it as
solid, though its API sends it unfilled, so Copperpour reads the hatch from the board
text. It lists as `filled: true`, and `transform_pcb_items` refuses to move it, as
KiCad's API would drop the hatch. A polygon is its outlines alone: KiCad fractures a
polygon with a hole into one outline (`EDA_SHAPE::SetPolyShape`,
`include/eda_shape.h:367-379`, which the API's create calls, `common/eda_shape.cpp:345`,
as does the boolean routine, `pcbnew/tools/item_modification_routine.cpp:534`), so none
arrives with a hole. A rounded rectangle's radius is held to half its shorter side, as
KiCad holds it. A ring that held an arc node or a rounded corner is read as chords, and
every edge of it is widened by the 100 nm chord error, as a zone's ring is; a Bézier
curve is flattened to chords within the same error and each is widened by it, where
KiCad flattens to the board's maximum error, 5 µm by default. A graphic on Edge.Cuts is
listed like any other.

A text and a text box are KiCad's own box of it, by which KiCad selects both: for a
text, the box of the text turned, for a text box, the box of its border. A region holds
a turned box exactly when it holds that box's axis-aligned box, so under `contained`
this is exact; under `intersecting` an oblique text or text box can be listed for a
region in the corner of its box, as KiCad's own crossing selection lists it.

`layers` takes any layer the board has, where it took copper layers only: a text's, a
text box's or a graphic's own layer, and a graphical zone's. A layer the board does not
have is still refused, as "the board has no layer …: its layers are …". `nets` selects
copper only: a graphic on a copper layer by its net, `""` for none. KiCad's API sends no
net for a text or a text box (`BoardText` and `BoardTextBox` have no net field,
`api/proto/board/board_types.proto:616-645`), and a graphic off copper is not copper, so
any `nets` leaves each out, `""` too. `references` leaves every kind but footprints out.

A text's row holds `layer`, `text` (as written), `x`, `y`, `rotation` and `locked`; a
text box's `layer`, `text`, `top_left`, `bottom_right`, `rotation` and `locked`; a
graphic's `shape`, its defining points (a polygon's `point_count`), `layer`, `locked`
and, on a copper layer, `net`. `geometry: true` adds a text's and a text box's `box`, and
a graphic's `width`, `filled` (a hatch counts), `corner_radius` (a rectangle's), `box`
and, for a polygon, `polygons` in the form zones give. Texts, text boxes and graphics
come after the zones, each list by UUID, so `limit` cuts them first. A board text that
does not parse fails the read when a graphic is read, as its hatch is read from it.
