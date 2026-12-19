### `render_schematic_png` types its expected refusals (patch release)

Issue #1681. `render_schematic_png` now returns typed errors for the following failures,
capturing no report. Every refusal but a failed write comes before the PNG is written; a
failed write may leave `output` partly written, as the write truncates it first.

- A `schematic` that does not exist, is not a regular file or cannot be read returns the
  refusals `export_schematic_pdf` returns for it: `file_not_found`, `invalid_argument` on
  `schematic`, or `plan_blocked` with `operation: "render_schematic_png"`; a name too long
  for the filesystem returns `invalid_argument` on `schematic`, as in `run_erc`. These are
  checked before kicad-cli starts.
- An `output` without a filename, with a NUL or a trailing path separator, or naming an
  existing directory returns `invalid_argument` on `output`, before kicad-cli starts. A
  PNG that cannot be written because of permissions, a read-only filesystem, a file where
  a directory is needed, a missing root or an invalid filename returns the same kind.
  Choose a file in a writable directory.
- When kicad-cli cannot be started because the executable was not found, the tool returns
  `plan_blocked`; when it exits with code 3 because it cannot load the schematic,
  `malformed_file` with the input path and CLI diagnostic. `set_visual_baseline` and
  `compare_visual_baseline` render through the same path and return the same two
  refusals; their `plan_blocked` names their own `operation`.

Other kicad-cli exits, timeouts, temporary-directory failures and other write failures
remain reportable. Successful responses keep their existing fields.
