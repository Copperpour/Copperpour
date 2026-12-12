### Schematic placement and analysis tools type unreadable sheet refusals (patch release)

`add_schematic_component`, `batch_place_components`, `add_power_symbol`
and `batch_add_power_symbol` now refuse an unreadable target sheet by
kind before writing anything, instead of returning a generic
`handler_error`:

- A missing schematic returns `file_not_found` with `error.path` set to
  the schematic path. Check the `schematic` path and retry.
- A directory passed as `schematic` returns `invalid_argument` on
  `schematic`. Pass the `.kicad_sch` file itself, not its folder.
- A non-UTF-8 sheet, a sheet that does not parse, or a file whose root
  is not `(kicad_sch ...)` returns `malformed_file`; the parse
  diagnostic inside the reason is truncated to 200 characters plus an
  ellipsis. Repair or replace the sheet in KiCad, then retry; the
  file is left untouched.

`add_schematic_component` also attaches its usual failed `outcome`
summary to these refusals. Arguments and successful responses are
unchanged. Before, `add_schematic_component`,
`batch_place_components`, and point-mode `add_power_symbol` accepted
a board file passed as a schematic as an empty sheet and could
rewrite it as one; pin-mode power placement refused it only later,
with a pin error. All four now refuse it up front as
`malformed_file`, like the other damaged-sheet cases. Other I/O and
lock failures while reading still return `handler_error`.

The schematic analysis readers (`list_schematic_wires` and the other
`sch_analysis` tools) load through the same shared loader, so their
missing, directory, and malformed classifications are the placers'
above. One classification changes for them: a lock-stage failure while
reading now propagates as `handler_error` instead of being classified
by the lock error's kind. An unusable lock state root (for example
`COPPERPOUR_STATE_DIR` under `/proc`) previously reported
`file_not_found` for a sheet that exists and stayed out of issue
capture. Fix the lock state root and retry.
