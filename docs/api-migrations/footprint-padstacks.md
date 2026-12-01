### Typed placement and the library refresh carry front/inner/back pad stacks (minor release)

`update_footprints_from_library`, `update_pcb_from_schematic`, `place_component`,
`place_component_array`, `duplicate_component` and front-side repairs by
`repair_corrupted_footprints` now carry a library pad's
`(padstack (mode front_inner_back) …)`: the inner layers' and the back's copper shape,
size, offset, trapezoid delta, rounding and chamfer. A refresh that used to report
`conflict` with `pad clause 'padstack' is not supported by typed library refresh` now
plans the footprint, and a changed inner or back layer plans `pads`. Placement no
longer lists the pad stack as left out.

On a footprint flipped to the back, KiCad mirrors each layer and swaps the front's
copper with the back's. The pad's own clearance, zone connection and thermal settings
belong to the front copper and go to the back with it, where KiCad's API does not
report them. The refresh therefore gives such a pad no clearance, an inherited zone
connection and the pad stack's default spoke angle for its new front shape, as KiCad
holds a footprint it flipped itself.

Still refused by the refresh and left out by placement, with the reason named: the
`custom` pad stack mode (#1180), a layer's own `clearance`, `zone_connect`, `thermal_gap` or
`thermal_bridge_width` (KiCad's API carries one set per pad), a custom-shaped layer,
and a custom pad with a pad stack. A malformed pad stack is refused with the pad
named. Rerun a previous refresh dry run to obtain a new plan revision.
