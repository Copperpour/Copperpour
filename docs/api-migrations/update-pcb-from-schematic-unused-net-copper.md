### `update_pcb_from_schematic` moves copper on a net KiCad removes to no net (minor release)

KiCad's Update PCB removes each net that no pad holds after the update, and
the copper still on it goes to no net. When such a net has also left the
schematic, the plan now moves that copper to no net in its commit, and lists
each item in `copper_net_changes` with `to` empty. The net itself is not
deleted from KiCad's net list; only the items leave it.

- Each track and arc on the net, except copper KiCad lists as connected to an
  acknowledged reassigned pad. KiCad's commit moves copper routed to pads that
  all take one new net, so the plan leaves it. Copper routed only to pads that
  take two different nets, or no net, stays on the old net in KiCad, so the
  plan moves it to no net. Copper joined to the pad through a copper zone, or
  by a route the zone check cannot follow, is left as well, and the apply
  counts any of it still on the old net in `connected_copper_through_zone`.
  `kind` is `track` or `arc` for these entries.
- Each via and copper zone on the net that neither the pads moving off the net
  nor a pad connected to the zone gives a new net. This includes a zone whose
  net name starts with a schematic net's name, which is still not given a new
  net. Before, these stayed with a `via_net_not_in_schematic` or
  `zone_net_not_in_schematic` note. The note now comes only when a pad keeps
  the net.

A plan whose only change is such a move is `ready`, not `noop`, for example
after a footprint was deleted in the editor and its tracks were left. The moves
are part of the plan revision. The apply reads each item back and counts it in
`coverage.copper_net_changes`. An item that reads back on another net is
`board_readback_differs`. A read that fails is `apply_readback_unchecked`, as
for vias and zones.

The copper connected to each acknowledged reassigned pad is now read when the
plan is made. Before, it was read just before the commit. A dry run reads it
only when a track is on a net the schematic does not have. KiCad busy or not
ready for that read refuses the plan as `plan_blocked`, as other planning reads
do. Any other failure is a `connected_copper_unchecked` note in the dry run as
well as the apply, for example on KiCad before 10.0.1, or a reply without a
payload, which was read as an empty list before. Then no track on a net such a
pad leaves for another net is moved, and the apply is `partial` when the plan
left such a track on a net KiCad removes, whether or not KiCad's commit then
moved it. When the apply's copper check runs, it names the tracks left on
a net that left the schematic with `track_net_not_in_schematic`, as before.
