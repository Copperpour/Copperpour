### Footprint refresh recognizes saved rotated graphics (patch release)

When planning, `update_footprints_from_library` accepts the coordinates of a
rotated footprint's lines, circles, arcs and polygon vertices when KiCad's
save and reopen produces the exact geometry observed in the editor.
This can turn a graphics-only plan into `noop`. Coordinates that differ
from both the immediate and saved representations still plan a change,
including edits as small as one nanometre. If an apply sends graphics that
the plan treated as save/reopen equivalents, immediate readback still checks
the sent coordinates. A mismatch reports `mutation_outcome_uncertain` with
the commit acknowledged. Inspect the footprint in KiCad before retrying.

Pre-upgrade revisions are refused before a commit with the `stale_plan_revision`
diagnostic. Run a fresh dry run and apply its revision.
