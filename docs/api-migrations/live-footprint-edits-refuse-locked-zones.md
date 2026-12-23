### Live footprint edits refuse a footprint that owns a locked zone (patch release)

KiCad's API never sets or reads a zone's lock, so a footprint a tool updates over the API
comes back with every zone it owns unlocked: a locked rule area inside a footprint lost
its lock while the tool reported success. On a board open in KiCad, these tools, which
refuse a footprint that owns groups, now refuse it in the same cases, before anything is
written, when it owns a locked zone:

- `move_component`, `rotate_component`, `set_component_placements`, `repeat_layout` and
  `align_components`;
- `edit_component`, `set_footprint_field`, `edit_footprint_field` and
  `set_footprint_field_style`;
- `edit_board_footprint_graphic`, `set_pad_net` and `set_placed_footprint_models`.

The refusal is `plan_blocked`, with a reason per footprint naming it, how many locked
zones it owns, and the KiCad PCB editor action that keeps them locked.
`repair_corrupted_footprints` reports such a footprint with a
`footprint_children_not_carried` diagnostic, so its plan is a `conflict`. Make such edits
in KiCad's PCB editor, or unlock the zone first. Arguments and response fields do not
change. `update_footprints_from_library`, `transform_pcb_items` and
`set_teardrop_settings` are unchanged; `update_pcb_from_schematic` has a note of its own.
