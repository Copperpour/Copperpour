### Schematic bus tools name all faulty fields and type file read/parse refusals (minor release)

All four `sch_bus` tools (`add_bus`, `batch_add_bus`, `add_bus_entry`, and
`connect_pins_to_bus`) now return typed refusals when the schematic read fails
for a missing or non-UTF-8 file, `add_bus_entry` refuses S-expression parse
errors before writing, and multi-field argument refusals name every involved
field and document their `error.field` contract:

- **Multi-field `invalid_argument` diagnostics:** `add_bus` keeps
  `error.field` set to `x2` (now documented in its tool description for
  segments whose X and Y deltas both exceed `0.01` mm) and names `x1`, `y1`,
  `x2`, and `y2` in `error.reason`. `connect_pins_to_bus` keeps `error.field`
  set to `bus_y` (now documented in its tool description for post-schema
  both/neither checks) and names `bus_y` and `bus_x` in `error.reason`.
- **Missing or non-UTF-8 schematics:** once argument validation reaches the
  schematic read, all four bus tools now return `file_not_found` (with `path`
  and `absolute_path`) when the read fails with `NotFound` and `malformed_file`
  when it fails with `InvalidData` (non-UTF-8 bytes), instead of generic
  `handler_error`. Denied file reads and Windows sharing violations also return
  `file_not_found`. Lock-file I/O errors remain `handler_error`, and an unavailable
  lock directory is `conflict`, as for the other schematic tools. Check the path or
  repair the file before retrying.
- **`add_bus_entry` and `connect_pins_to_bus` use the shared schematic
  loader:** both read and parse the sheet as the other schematic tools do,
  before writing. A sheet that does not parse, or whose root is not
  `(kicad_sch ...)`, returns `malformed_file` and is left untouched; before,
  `add_bus_entry` wrote to it and fell back to default side labels. The
  parse diagnostic is `Cannot parse schematic '<path>': <parser diagnostic>`
  in both `message` and `error.reason`, with the parser diagnostic bounded to
  200 characters and without the duplicated `Parse error:` prefix
  `connect_pins_to_bus` used to give. A directory passed as `schematic`
  returns `invalid_argument` on `schematic` instead of `handler_error`.
  `add_bus` and `batch_add_bus` do not parse the sheet, so a directory still
  returns `handler_error` there.
