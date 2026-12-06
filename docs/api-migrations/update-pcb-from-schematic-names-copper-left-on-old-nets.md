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
  than delete it.
- `track_net_not_in_schematic`: a track or arc not already named as
  `connected_copper_on_old_net` stays on an old net that left the schematic,
  where KiCad's Update PCB would leave it on no net. It carries `kiid`.
  Reroute or delete it.

When the check cannot run, for example on KiCad before 10.0.1, or KiCad lists a
pad or its connected copper without a KIID, a `connected_copper_unchecked` note
says so; `routed_copper`, `drc` and the outcome are as before. Tracks left on a
reassigned pad's old net that left the schematic are still named when the routed
copper could be read before and after the commit. Other nets that left the schematic
are not checked.
