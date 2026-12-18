### `export_manufacturing_package` refuses a missing board or a file as `output_dir` before exporting (patch release)

When `export_manufacturing_package` exports from the saved board (any package
but a JLCPCB assembly package) and the board file does not exist, it now returns
`file_not_found` with the board path (`error.path`). It returned a reportable
`handler_error`, and with a non-empty `gerber_layers` it first created
`output_dir` and returned an incomplete package. When `output_dir` is a file,
lies under one, or holds a file named `gerbers` where the package's Gerber
folder goes, it now returns `invalid_argument` with `error.field` `output_dir`
instead of `handler_error`. In both cases nothing is exported or written, and
the refusal is not reported as an issue.
`generate_jlcpcb_order_link` builds the same package, so a PCB-only order of a
missing board returns the same `file_not_found`.

An incomplete package still returns `handler_error` with the files it wrote.
Successful responses are unchanged.

Callers should branch on `error.kind`: for `file_not_found`, pass the path of a
saved `.kicad_pcb` file; for `invalid_argument` with `error.field` `output_dir`,
choose another `output_dir` where the `gerbers` folder can be created, or move
the file the message names.
