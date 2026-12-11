### `validate_for_manufacturing` and `update_pcb_from_schematic` refuse an `output` over the board's project files (patch release)

`output` is now checked as `run_drc` checks it: in `validate_for_manufacturing`
before the board is read, and in `update_pcb_from_schematic` after the saved
schematic hierarchy is read and before the netlist export or any read of the
live board. Both tools return `invalid_argument` on `output` when it names the
board's same-stem `.kicad_pro`, `.kicad_dru`, `.kicad_sch` or `.sch`, a path
with a `.kicad_sch` or `.sch` extension, or an existing file that starts with
a schematic header, and when the destination or one of those same-stem files
cannot be resolved safely, such as a dangling link. Before, a report could
replace the board's project or custom-rules file, and in
`validate_for_manufacturing` a schematic too. Choose a separate report file,
for example a `.json` path beside the board; if it is still refused, check the
board's same-stem files for a dangling link.

When the destination cannot be inspected, for example because a parent
directory cannot be searched, the tool fails with `handler_error` naming the
cause before the check completes, and the sync plans and applies nothing.
