### Numbered placement designator checks return structured errors (minor release)

When `add_schematic_component` or `apply_template` cannot read designators
from its in-memory schematic candidate, the refusal now returns
`error.kind: "plan_blocked"`. `error.operation` names the tool, and
`error.reasons` includes the schematic path and diagnostic. Use `message`
for display. This check runs before saving; the error alone does not establish
that the saved file is malformed.

`add_schematic_component` also attaches `outcome` to the structured refusal.
It reports `status: "failed"`, `source: "preflight"`, zero completed placements
and a whole-request retry after the reported condition is corrected.

`batch_place_components` reports this failure as `failures[].kind:
"plan_blocked"`, retaining the diagnostic text in `failures[].message` and
`errors[]`. Existing partial-batch behavior is unchanged: only items that
pass placement preflight can be saved. A numbered reference already held
by an unrelated symbol still returns `invalid_argument`.
