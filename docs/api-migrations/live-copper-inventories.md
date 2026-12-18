### The live copper check requires typed inventories (patch release)

The copper check in `move_component`, `rotate_component`, `set_component_placements`,
`align_components`, `flip_component`, `repeat_layout` and `transform_pcb_items` now
refuses a missing, mistyped or unreadable `GetItems` payload for footprints, vias,
tracks or arcs. Each requested inventory must contain items of the requested type
with readable, distinct IDs. A typed, successful reply with no items is still valid.

These failures return `plan_blocked` before any write, even on a preview or with
`allow_copper_conflicts`. A bad footprint payload or a rejected inventory request
no longer looks like a missing reference or an uncertain write. Check the reported
cause and any KiCad status, then preview again when the live board can be read.
