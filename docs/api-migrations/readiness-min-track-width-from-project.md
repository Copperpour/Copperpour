### `validate_for_manufacturing` and `audit_manufacturing` read the minimum track width from the project file (patch release)

Both tools compared the board's minimum track width with the fab's by looking
for `(min_trace_width …)` in the `.kicad_pcb`. KiCad 10 writes no such entry; it
keeps the minimum in the project file as
`board.design_settings.rules.min_track_width`. So on a KiCad-saved board the
comparison never ran, and neither tool said so.

They now read the minimum from the `.kicad_pro` beside the board (same file
stem), where `get_design_rules` and `set_design_rules` read and write it, and
report that domain as `sources.project_settings`: `project_file`, or
`unavailable` when the minimum could not be read. A minimum below the fab's is
an `error`, as before. When the project file is missing, unreadable, not valid
JSON or has no numeric minimum:

- `validate_for_manufacturing` adds a `warning` issue saying the comparison did
  not run and why, so a board that passes every other check gets `NEEDS REVIEW`
  where it got `READY`. Like every issue, it is counted in `issues_count` and
  listed only within `limit`;
- `audit_manufacturing`, once it has read the board, adds an entry with code
  `min_track_width_not_compared` to a new `diagnostics` list;
- `run_design_review`, which runs `audit_manufacturing` when given a board,
  carries that diagnostic and `sources.project_settings` into its own response,
  so its status is `partial` and its verdict `INCOMPLETE`.

The comparison checks the rule setting, not the width of routed tracks. The
legacy board-wide `(trace_min …)` entry of KiCad 5 boards is not read.

Keep the `.kicad_pro` KiCad saves beside the board. Callers that compare
`sources` exactly should accept `project_settings`, and callers of
`audit_manufacturing` should read `diagnostics`.
