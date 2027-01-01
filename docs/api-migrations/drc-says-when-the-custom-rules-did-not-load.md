### `run_drc` says when KiCad did not load the custom rules (patch release)

KiCad drops every rule of a `.kicad_dru` it cannot parse and says nothing of it in the DRC
report, so `run_drc` and `get_drc_violations` could return a complete, clean result that no
custom rule had checked. Both now add `custom_rules_diagnostic`: `null`, or the reason the
result cannot be read as checked by the project's custom rules, with the faults found in
the file. With a diagnostic, `outcome.status` is `partial`, and a report written to
`output` carries it too.

A rules file in which Copperpour's own check finds a fault costs a second kicad-cli DRC,
which asks KiCad whether it loads the file.

`live_board: true` does not check this. Treat a non-null `custom_rules_diagnostic` as a
DRC whose custom rules are not known to have run.
