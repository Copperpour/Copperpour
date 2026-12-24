### `move_connected` moves a symbol with its connections (minor release)

`move_connected` no longer refuses every call with `unsupported_capability`. It takes
`schematic`, `reference`, `x` and `y`, and moves every placed unit of the symbol by the
same offset, as `move_schematic_component` does without `unit`. It has no `unit` of its
own. What is connected to the symbol's pins follows in one of three ways:

- A wire between two of the symbol's pins travels with it. So does a wire island on its
  pins that reaches nothing that stays, with the labels, junctions, directive labels and
  no-connects on it. `items_moved` counts the wires, labels, junctions and directive
  labels by kind, as `move_region` does, and `no_connects_moved` lists the no-connects.
- A horizontal or vertical wire that goes on to something that stays keeps its line, and
  its end on a moved pin slides along it (`wires_stretched`).
- Any other contact of a moved pin stays where it is: another symbol's pin, a sheet pin,
  a bus entry, a second such wire end, a diagonal wire.

A new wire then joins each pin to what it left (`wires_added`). It is
`add_schematic_connection`'s route, straight or by one elbow, with one more rule: it
never lies along a wire already there. A no-connect flag on a moved pin travels with it,
as it does for `move_schematic_component`, and junction dots are added or removed where
the wires now need them (`junctions_added_count`, `junctions_pruned_count`). A junction
removed on the way counts there, not in `items_moved`.

A symbol already at the target, after the snap to the 1.27 mm grid, moves nothing:
`moved_units` is 0 and the file is not written.

Nothing is written unless every pin keeps its net, every named net its name, and every
pin, label, junction, directive label and no-connect the wires it touches. A move is
refused with `plan_blocked`, and its `reasons`, when:

- a pin's net or a named net would change;
- a pin, label, junction, directive label or no-connect would be left off its wire, or
  come under a wire of other pins;
- a placed symbol's pins cannot be resolved;
- a sliding wire would be left with no length;
- a moved wire would lie along another wire;
- a new wire cannot be routed, as `add_schematic_connection` could not route it or
  because every route lies along a wire.

A no-connect whose pin cannot be followed refuses the move as it refuses
`move_schematic_component`. The tool does not judge the drawing otherwise;
`check_schematic_overlaps` does.

A caller that caught `unsupported_capability` and fell back to
`move_schematic_component` and re-routing can call `move_connected` first, and keep the
fallback for a refusal.
