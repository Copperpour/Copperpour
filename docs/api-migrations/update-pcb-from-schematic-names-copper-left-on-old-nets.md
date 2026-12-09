### `update_pcb_from_schematic` names copper left on a reassigned pad's old net (minor release)

The `routed_pad_net_change_acknowledged` note said KiCad's commit carries the
tracks joined to the pad. KiCad moves the copper connected to a pad only when
it reaches no pad keeping another net, and the note now says so.

After an acknowledged apply, the response names two kinds of copper left on a
reassigned pad's old net. It is not a list of all copper on that net: zones, and
tracks, arcs and vias not connected to the pad on an old net still in the
schematic, are not named. The counts and the outcome are unchanged:

- `connected_copper_on_old_net`: a track, arc or via connected to the pad
  stays on the pad's old net. It carries `reference`, `net_change` and `kiid`.
  The item can still connect a pad that keeps that net, so reroute it rather
  than delete it. When KiCad's list for the pad, read before the commit,
  holds a filled copper zone, only copper reached from the pad's centre
  through track and arc ends and via centres that meet exactly, layer by
  layer, is named this way; a via joins the layers its drill spans.
- `connected_copper_through_zone`: the other tracks, arcs and vias in that
  list that are still on the pad's old net after the commit, counted in one
  note per pad when there are any. It carries `reference` and `net_change`.
  Copper joined to the pad only through the zone can stay on a net still in
  the schematic; inspect them for a direct route to the pad, for example one
  ending off the pad's centre.
- `track_net_not_in_schematic`: a track or arc not already named as
  `connected_copper_on_old_net` stays on an old net that left the schematic.
  It carries `kiid`. Reroute or delete it.

When the check cannot run, for example on KiCad before 10.0.1, or KiCad lists a
pad or its connected copper without a KIID, a `connected_copper_unchecked` note
says so, and `routed_copper` and `drc` are still reported. Tracks left on a
reassigned pad's old net that left the schematic are still named when the routed
copper could be read before and after the commit. Tracks left on other nets that
left the schematic are not named. What the sync now moves to no net, and when
that note comes in the dry run or makes the apply `partial`, is in
`update-pcb-from-schematic-unused-net-copper.md`.
