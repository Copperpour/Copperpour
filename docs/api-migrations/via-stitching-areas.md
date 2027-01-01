### Via tools refuse or skip KiCad 11 stitching and guard area vias (minor release)

Issue #1897. KiCad 11 has via stitching areas and guard areas, where KiCad generates the
vias itself. Before this change, on KiCad 11.0.0-rc1, Copperpour's via tools changed
those vias and reported success, but KiCad's next refill of all zones generated the area
again. A deleted via came back, a re-netted via disappeared, and moving one via shifted
the whole grid of its area.

Generated vias are now handled as follows:

- `move_via`, `delete_via`, `set_via_positions`, and `apply_copper` (its `remove` list)
  refuse a generated via with `plan_blocked` before writing anything, naming the via and
  its area.
- `set_routing_net` and `delete_routing` refuse a generated via the same way when `uuids`
  names it. When the selection is by `nets` or `all`, they leave generated vias out and
  count them in the new `generated_vias_left_out` response field (`0` when there are
  none; the field is always present).
- `transform_pcb_items` already refused generated vias. `set_routing_lock` still accepts
  them, because a lock survives the refill.

Nothing changes for vias that belong to no area, or for boards open in KiCad 10, which
has no via stitching or guard areas.

A new read-only tool, `list_via_stitching_areas` in the `pcb_zones` toolset, lists the
areas of the live or saved board (`board_source`) with their settings and `via_count`.
Setting `include_vias: true` adds the vias' UUIDs in `via_uuids`.

Callers that hit `plan_blocked` should leave generated vias out of the call, or change
or delete the area in KiCad. Call `list_via_stitching_areas` with `include_vias: true`
to see which vias are generated.
