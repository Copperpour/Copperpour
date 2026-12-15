### `align_components` refuses to land a pad on another net's copper (minor release)

`align_components` now runs the copper check that `set_component_placements`,
`move_component` and `rotate_component` run on a live board
([#261](https://github.com/Copperpour/Copperpour/issues/261)). Before any
change it tests each aligned footprint's pads, at their aligned position,
against the vias, tracks and arcs of other nets, and refuses the whole
alignment as `plan_blocked` if a pad would overlap one: no commit is opened
and nothing moves. As for the other three tools, only overlap counts;
clearance, zones and the pads of other footprints, including others in the
same alignment, are not checked. A check that cannot complete, for example
because KiCad gives no outline for a pad, also refuses the alignment as
`plan_blocked`, whatever `allow_copper_conflicts` says.

It takes the same two optional booleans, both default `false`:

- `allow_copper_conflicts: true` aligns anyway despite conflicts and still
  returns them, with a `warning`.
- `dry_run: true` moves nothing and returns the check, `dry_run: true`,
  `source`, and `count` and `placements`, each footprint's `reference` with
  its `current` and `target` pose (`x`, `y`, `rotation`).

The success response and the conflict refusal now carry `copper_check`, in
the same form as the other three tools. `aligned_count` and `components` are
unchanged.

A reference no footprint carries is now refused in the check, before any
commit, with the reason `footprint <reference> not found on board`
(`footprints <a>, <b> not found on board` when several are missing). The
error kind is unchanged: `invalid_argument`, naming the first missing
reference as `references[i]`.
