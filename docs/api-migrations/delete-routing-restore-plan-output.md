### `delete_routing` can write `restore_plan` to a file (minor release)

Issue #1844. With the new optional `output`, `delete_routing` writes the restore plan to
that path as JSON, before it deletes anything. The response then has
`restore_plan_output`, the path, and `restore_plan_tracks`, `restore_plan_arcs` and
`restore_plan_vias`, the plan's counts, in place of `restore_plan`. Without `output`
nothing changes.

The file holds the same `tracks`, `arcs` and `vias` as the inline plan, for
`apply_copper`. A dry run and its apply can name the same path. A file that holds anything
but this same plan is refused, as it may be the only record of copper an earlier call
deleted: give each deletion its own path. If the file cannot be written, nothing is
deleted.
