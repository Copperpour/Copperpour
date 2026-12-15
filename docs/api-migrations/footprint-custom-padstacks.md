### Typed placement and the library refresh carry custom pad stacks (minor release)

`update_footprints_from_library`, `update_pcb_from_schematic`, `place_component`,
`place_component_array`, `duplicate_component` and front-side repairs by
`repair_corrupted_footprints` now carry a library pad's `(padstack (mode custom) …)`:
each named copper layer's shape, size, offset, trapezoid delta, rounding and chamfer.
Placement used to refuse such a footprint as `malformed_file`, and the refresh and the
sync's replacement with `pad stack mode 'custom' is not supported by typed library
refresh`. The refresh now plans it, and a changed layer plans `pads`.

A layer's `(zone_connect -1)`, which KiCad writes on most layers of a custom pad stack, is
an inherited connection and is no longer refused, in either pad stack mode.

A layer the library leaves out gets the pad's own copper, as KiCad reads it. A front-side
placement sends every copper layer, as KiCad keeps the library's for a footprint it
places. A back-side placement and the refresh send only the board's copper layers, as
KiCad writes them when it saves the board, and the refresh compares only those. On a
footprint flipped to the back, each layer's copper moves to its flipped layer (on 4
copper layers, In1.Cu to In2.Cu), and the pad gets no clearance, an inherited zone
connection and the pad stack's default spoke angle for its new front shape, as for a
front/inner/back pad stack. KiCad's own flip, in its Update Footprints from Library and
its DRC library check, folds the layers a board lacks onto In1.Cu in no set order, so for
a library whose In2.Cu differs from those layers KiCad's check can report a back-side
footprint as different from the library.

Still refused by the refresh, with the reason named, and by placement, naming the pad: a
layer's own `clearance`, `thermal_gap`, `thermal_bridge_width` or any other
`zone_connect`, and a custom-shaped layer, whose primitives a later release is to carry
(#1180). Rerun a previous refresh dry run to obtain a new plan revision.
