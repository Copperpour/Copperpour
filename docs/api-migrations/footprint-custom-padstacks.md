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

A layer may also be custom-shaped, in either pad stack mode, and a custom pad may have a
pad stack: placement and the refresh carry each layer's `(options (anchor …))` and
`(primitives …)`, and the refresh compares and verifies them. A custom-shaped layer is
refused, naming the pad and the layer, for what a custom pad's own shape is refused for,
such as a `gr_curve` primitive or, now for both, a primitive outside KiCad's coordinate
range. On a footprint on the back, the refresh and the sync's
replacement now mirror each custom primitive, of a custom pad as of a custom-shaped layer,
as KiCad's flip does; they used to send a back-side custom pad's primitives unmirrored.
The refresh no longer compares a primitive's layer, which KiCad's flip moves to B.Cu and
its library check ignores.

Still refused by the refresh, with the reason named, and by placement, naming the pad: a
layer's own `clearance`, `thermal_gap`, `thermal_bridge_width` or any other
`zone_connect`. A refresh plan revision from an earlier version is refused as stale: rerun
the dry run to obtain a new one.
