### `edit_footprint_pad` names a missing, non-UTF-8 or non-file footprint, and an unusable lock directory refuses as `conflict` (minor release)

`edit_footprint_pad` now returns typed refusals for the footprint file it
cannot read, instead of a generic `handler_error`:

- A footprint path that does not exist (including one whose parent
  directory does not exist either) returns `file_not_found`
  (`error.path`, `error.absolute_path`).
- A footprint holding non-UTF-8 bytes returns `malformed_file`
  (`error.path`, `error.reason`).
- A `footprint_path` naming a directory or another non-regular file
  returns `invalid_argument` with `field: "footprint_path"` and reason
  "must name a regular file".

These refusals happen before any write, leave the file on disk untouched,
and are no longer captured as issue reports. They match what
`set_footprint_graphics`, `set_footprint_metadata` and
`set_footprint_models` already return for the same footprint file.

The shared document lock had the same two holes, and both are closed in
the writer and the shared read helpers, so every tool that reads or
writes a saved KiCad file through the lock benefits (for example
`edit_footprint_pad`, `set_footprint_graphics`,
`set_footprint_metadata` and `set_footprint_models`):

- When Copperpour's lock directory cannot be prepared — a regular file
  sits where the `locks` directory belongs, or the state root cannot be
  created — the tool returns `conflict` with the lock directory as the
  single `error.paths` entry and a message naming the
  `COPPERPOUR_STATE_DIR` remedy, instead of a generic `handler_error`
  (Windows error 183 in #1395). These refusals are likewise not
  captured as issue reports.
- The shared required/optional read helpers now classify only
  document-stage failures, so a lock-stage failure is no longer
  answered as `file_not_found` about an existing document.

Unchanged: a footprint that does not parse, has the wrong root, or holds a
malformed direct child still returns `invalid_argument` naming
`footprint_path`; a file changed between read and write still returns
`conflict`, and a replaced file that cannot be read back still returns
`mutation_outcome_uncertain`; other I/O failures (including lock-file
failures that are not lock-directory preparation) still return
`handler_error`.

Callers should branch on `error.kind`: for `file_not_found`, check the
path against the `.kicad_mod` file in the library directory; for
`malformed_file`, find and re-encode the invalid bytes as UTF-8 and
retry. Do not resave a non-UTF-8 footprint in KiCad without checking the
diff: KiCad 10.0.8 loads it and silently drops the text holding the
invalid byte. For a lock-directory `conflict`, remove the file occupying
the lock directory named in `error.paths`, or point
`COPPERPOUR_STATE_DIR` at a writable directory, then retry unchanged.
