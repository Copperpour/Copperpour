### `flip_component` refuses to land a pad on another net's copper (minor release)

KiCad gives a via or track the net of a pad that lands on it when it flips a footprint,
as it does when it moves one, and reports nothing
([#261](https://github.com/Copperpour/Copperpour/issues/261)). On a live board,
`flip_component` now runs the copper check that `set_component_placements`,
`move_component`, `rotate_component` and `align_components` run. Before the flip it
mirrors each pad's outline top to bottom about the footprint's anchor, as KiCad's flip
does, and tests it on the layer the flip moves it to (F.Cu and B.Cu swap, `In<k>.Cu` goes
to `In<N-1-k>.Cu`) against the vias, tracks and arcs of other nets. If a pad would overlap
one, the flip is refused as `plan_blocked` and nothing is flipped. As for the other tools,
only overlap counts; clearance, zones and the pads of other footprints are not checked. A
check that cannot complete also refuses the flip as `plan_blocked`, whatever
`allow_copper_conflicts` says. A footprint already on the requested side does not move,
and its check tests no pads.

Right after a native flip, KiCad answers a pad's outline as it was before the flip, and,
for a pad with copper on one side only, its padstack presence too. When the check sees
that on a footprint it is about to flip again, presence that contradicts a pad's layers or
an outline that misses a pad centred on its copper, it cannot complete: the flip is
refused as `plan_blocked` naming that cause, until the board is saved and reopened in
KiCad. A pad with copper on every layer gives no such sign when its stale outline still
covers it (it moved less than half its size, close to the anchor's line) or when its
copper is drawn off its centre; a second flip of it before then is tested where it is
rather than where it lands. The check runs before the native flip, so on a KiCad older
than 10.0.6 a refusal of the check comes before the `unsupported_capability` error.

It takes the same two optional booleans, both default `false`:

- `allow_copper_conflicts: true` flips anyway despite conflicts and still returns them,
  with a `warning`.
- `dry_run: true` flips nothing and returns the check, `dry_run: true`, `source`, and
  `count` and `placements`, the footprint's `reference` with its `current` and `target`
  pose (`x`, `y`, `rotation`, and here `layer`).

The success response and the conflict refusal now carry `copper_check`, in the same form
as the other tools. With no live KiCad holding the board, the file is flipped as before
and `copper_check.status` is `not_run`; a dry run there writes nothing and returns `dry_run`,
`reference`, `layer`, `changed`, `source`, `fallback_reason` and `copper_check`.

`duplicate_component` and `place_component_array` are unchanged: the pads they add carry
no net, and KiCad 10.0.9 leaves the net of copper under such a pad as it was.
