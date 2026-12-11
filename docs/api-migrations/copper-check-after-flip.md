### Copper check follows a footprint flipped on the live board (patch release)

Immediately after `flip_component` flips a footprint on a board open in KiCad
10.0.8, KiCad's padstack-presence answers still name the layer the footprint
came from, until the board is saved and reloaded. The copper check behind
`move_component`, `rotate_component`, `set_component_placements`,
`repeat_layout` and `transform_pcb_items` trusted those answers, so in that
window it tested the flipped pads on their previous side: `copper_check`
reported false conflicts there and could miss real overlaps on the new side
(#1287).

The check now reads each pad's layers from its own padstack, as KiCad reports
them, and distrusts a presence answer that contradicts them. In that window
`copper_check.coverage.layers` and `conflicts` therefore change to the side
the footprint now occupies; on a board whose presence answers agree with the
padstacks, results are unchanged. A layer a pad does not list is no longer
tested on the strength of a missing or unknown presence answer alone. No
arguments or response keys change, and saving and reloading the board between
`flip_component` and a move is no longer needed for a correct check. Nothing
needs to change in calls; a caller that allowed conflicts it saw only in that
window should re-run the check.
