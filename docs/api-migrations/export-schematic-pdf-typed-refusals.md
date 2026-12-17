### `export_schematic_pdf` types its expected refusals (patch release)

Issue #1595. `export_schematic_pdf` now returns typed errors for the following
failures, without publishing a PDF, replacing an existing PDF, or capturing a
report. Parent directories created while preparing an export may remain.

- A `schematic` that does not exist or cannot be reached because a regular
  file blocks its path: `file_not_found`, with `path`, `absolute_path`, and
  the operating system's diagnostic in the message. An empty path, a path
  with a NUL byte, or a target such as a directory that is not a regular file
  returns `invalid_argument` on `schematic`. Permission denied when looking up or opening it
  returns `plan_blocked` with `operation: "export_schematic_pdf"`. Check the
  path and the server account's access.
- An `output` without a filename, with a NUL or trailing slash or backslash,
  or naming an existing directory returns `invalid_argument` on `output`.
  The same kind is returned when a file, permissions, a read-only filesystem,
  or a missing output root prevents preparing the staging directory, or
  kicad-cli exits with code 4 because it cannot prepare its output directory.
  Choose a file in a writable directory.
- When starting kicad-cli reports that the executable was not found, the tool
  returns `plan_blocked`. Install KiCad 10 or point the Copperpour `kicad_cli`
  setting to the executable.
- When kicad-cli exits with code 3 because it cannot load the schematic, the
  tool returns `malformed_file` with the input path and CLI diagnostic. Open
  the schematic in KiCad to diagnose the load failure.

Unexpected failures such as other exit codes, timeouts, missing artifacts
after a successful CLI exit and rename failures remain reportable.
Unexpected output preparation failures include the destination and the cause
in the caller's diagnostic.
Successful responses keep their existing fields.
