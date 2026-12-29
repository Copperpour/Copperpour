### `replace_board_outline` writes arcs the way KiCad stores them (patch release)

Issue #2020. Whenever an arc's `mid` lies more than a radius from halfway (from +x
towards +y), KiCad swaps its ends and recalculates `mid` from a rounded centre. For an
arc running against KiCad's direction, the moved `mid` could pass the 10 nm readback
limit on a live board and return `mutation_outcome_uncertain` even though the outline
was written. For an arc over 120 degrees running KiCad's way with `mid` near an end,
KiCad stored the rest of the circle: a live board returned `mutation_outcome_uncertain`
with the wrong outline, while a saved file was confirmed and KiCad opened it with the
wrong arc.

`replace_board_outline` now writes arcs in KiCad's direction on live boards and saved
files, and uses the arc's halfway point when `mid` is more than half a radius from it.
Callers may read back `start` and `end` swapped (now also in saved files) and `mid` at
halfway; the arc itself is unchanged. No argument, response key, or error kind changes.
