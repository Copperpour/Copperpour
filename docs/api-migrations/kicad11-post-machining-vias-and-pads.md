### KiCad 11 post-machined vias and pads decode and round-trip (patch release)

On KiCad 11, `PostMachiningProperties` changed `size`, `depth`, and `angle` from
`int32` to `Distance`/`Angle` messages. Previously, one counterbored or countersunk
via or pad caused whole-board queries (`query_pcb_items`, `query_vias`) and other
live PCB tools that read or update items (`move_via`, `set_via_positions`,
`move_component`, `get_editor_selection`, `mutate_editor_selection`, `flip_component`,
`apply_copper`, and `export_specctra_dsn`) to fail to decode the reply.

Copperpour now strips KiCad 11's message-typed post-machining `size`, `depth`, and
`angle` fields before decoding replies with the vendored KiCad 10 protocol, while
retaining KiCad's original bytes so live updates (`move_via`, `set_via_positions`,
`move_component`, `rotate_component`, `set_component_placements`, and sibling
updates) put them back unchanged.

A via that is created from one KiCad holds keeps them too: the copies `repeat_layout`
and `copy_routing_pattern` make on an open board, and a via that `apply_copper` removed
and puts back when it undoes a batch. The `plan_revision` of `apply_copper` covers them,
so a change to them since the dry run makes the plan `stale_target`.

On an open board, `repeat_layout` (its dry run too) and `copy_routing_pattern` now refuse
with `plan_blocked` to copy a track, arc or via that holds any other data from a newer
KiCad that Copperpour cannot read and cannot tell is valid for the copy. Before, the copy
silently came without it. The message names the item and the field, and nothing is
written. Copy that item in KiCad, or leave it out of the copied region; `repeat_layout`
also takes `copy_routing: false`.

KiCad 10 `int32` post-machining values and corrupt payloads are left untouched (corrupt
payloads still fail decoding). If a live update removes a via's or pad's
`front_post_machining` or `back_post_machining` submessage entirely, the update is
refused with `plan_blocked` naming the unread field (`field 3.12.*` / `field 3.13.*`
on a via, `field 6.12.*` / `field 6.13.*` on a pad) so the post-machining data is not
erased; make that change in KiCad instead.

Observed on KiCad 10.0.9 (host) and KiCad 11.0.0-rc1 (`kicad/kicad:11.0.0-rc1`).
KiCad 11.0.0 final is not yet released and remains unobserved.
