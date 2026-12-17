### `import_svg_logo` types SVG and saved-board read refusals (patch release)

`import_svg_logo` returned a generic `handler_error`, captured as an issue
report when issue reporting was on, when its `svg` file could not be read or
did not parse as SVG, and, when it edits the saved board file, when that board
was missing, a directory or not UTF-8 (#1573). These are now typed refusals,
and nothing is written:

- An SVG file that cannot be read, for example because it does not exist,
  returns `file_not_found` with the path (`error.path`, `error.absolute_path`)
  and the operating system's reason in the message; check the path and retry.
- An SVG file that is not UTF-8 text or does not parse as SVG returns
  `invalid_argument` on `svg` with the decoding or parsing error; pass a plain
  SVG file and retry. These SVG refusals come before KiCad is contacted.
- On the saved-file path, a missing board returns `file_not_found` with its
  path, a directory given as the board returns `invalid_argument` on `board`,
  and a board that is not UTF-8 returns `malformed_file`; pass the `.kicad_pcb`
  file and retry.

Successful responses and the other refusals are unchanged.
