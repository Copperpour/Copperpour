### Routing tools and `repeat_layout` refuse pads with no net (minor release)

Issue #2197. On commit KiCad gives a via, track or arc with no net the net of the copper
it joins, so that causes no short. A pad never takes a net that way, so a track, arc or
via on a net that touched a pad with no net left a `shorting_items` DRC short while the
tool reported success.

On an open board, `route_trace` and `route_differential_pair` now refuse a track on a net
that would touch a pad with no net, returning `plan_blocked` with `copper_check` and
writing nothing. Neither has an override. Draw a path clear of the pad, give the pad the
track's net first with `set_pad_net`, or use `apply_copper` with
`allow_copper_conflicts: true` (which leaves the DRC short until the pad has that net).

On an open board, `repeat_layout` now refuses a copied track, arc or via on a net that
would touch a pad with no net whose footprint stays, returning `plan_blocked` with
top-level `copper_check` and moving nothing. `dry_run: true` still succeeds and lists the
contact in `routing.copper_check`. `allow_copper_conflicts: true` still applies the
layout with a `warning`. Move the pad's footprint first, or apply with
`allow_copper_conflicts: true` and then give the pad the copy's net with `set_pad_net`.
The closed-board path is unchanged.

Vias, tracks and arcs with no net are still allowed, and a track with no net on a pad
with no net is still allowed.
