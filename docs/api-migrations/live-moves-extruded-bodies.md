### Live moves accept footprints with an extruded 3D body (patch release)

KiCad 11 can give a footprint a 3D body extruded from its outline. On a board open in
KiCad, tools that move or turn a footprint, such as `move_component`, `rotate_component`,
`set_component_placements` and `transform_pcb_items`, refused such a footprint with
`unsupported_capability` or `plan_blocked`
([#1903](https://github.com/Copperpour/Copperpour/issues/1903)). They now move it and send
the body back unchanged, because KiCad keeps its offset and rotation relative to the
footprint. Arguments and response fields do not change.
