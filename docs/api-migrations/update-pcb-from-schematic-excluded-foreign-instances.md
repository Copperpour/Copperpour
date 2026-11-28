### `update_pcb_from_schematic` resolves excluded-symbol instances from this hierarchy (patch release)

When a symbol marked Exclude from board (`on_board no`) has `(instances)` entries for
another project ahead of — or instead of — this project, `update_pcb_from_schematic` now
resolves the symbol's path and reference from this schematic hierarchy rather than every
`(project …)` block in `(instances)`. Footprints linked to those symbols are now labelled
with `reason: "excluded_from_board"` instead of `"symbol_removed"`, and
`coverage.skipped_by_flag` no longer double-counts foreign-project instance records. No
caller changes are required.
