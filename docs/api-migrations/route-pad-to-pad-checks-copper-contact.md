### `route_pad_to_pad` refuses a track that would touch another net (minor release)

Issue #1711. `route_pad_to_pad` now tests its track against the copper on the live board
before it writes, with `apply_copper`'s copper check: a track that would touch a pad
(KiCad's own outline), via, track or arc of another net, or a pad with no net, is a
conflict. Before that, both end pads must be on `net_name`: a route to a pad on another
net or with no net is refused as `plan_blocked`, on any layer, naming each such pad.

When the pads do not line up, the L drawn horizontal first is tried, then the L drawn
vertical first; the first clear one is written. The answer gains `path` (`straight`,
`horizontal_first` or `vertical_first`) and `copper_check` in `apply_copper`'s form. If
every path has a conflict, nothing is written and the call is refused as `plan_blocked`,
with one reason per conflict of the first path and its `copper_check`; draw a path you
choose with `route_trace`. A check that cannot complete is `plan_blocked` too; a busy or
not-ready KiCad keeps its retry guidance.

Only contact is tested, not clearance, holes, zones, copper graphic shapes or text, or
rule areas: `run_drc` checks those after a save. Before this change the track was
written whatever it crossed and reported as routed.
