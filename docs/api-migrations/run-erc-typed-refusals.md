### `run_erc` identifies schematic load and setup failures (patch release)

`run_erc` now returns specific errors instead of `handler_error` for these
failures, without writing the requested report:

- `file_not_found`: check the missing schematic path.
- `invalid_argument`: pass a regular schematic file and, if requested, an
  `output` filename in an accessible directory. Neither path may contain NUL.
  If the filesystem rejects a filename as too long, shorten it and retry.
  Direct handler calls also reject non-string `output` and invalid `severity`
  values. Omit `severity` for `warning`, or pass `error`, `warning` or `info`.
- `plan_blocked`: grant read access to the schematic or, if `kicad-cli`
  was not found, install KiCad 10 or set `kicad_cli` to its full path.
- `malformed_file`: `kicad-cli` rejected the schematic with exit code 3.
  Inspect `error.reason` for its diagnostic and open `error.path` in KiCad
  to check why it could not load.

Other CLI exits and unreadable or unrecognized ERC reports remain reportable
failures. They do not mean the schematic passed ERC.
