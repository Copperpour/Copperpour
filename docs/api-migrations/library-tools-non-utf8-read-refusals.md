### Library tools name a non-UTF-8 library or table as `malformed_file` (patch release)

Seven library tools read a file they then edit or append to, and a file
holding non-UTF-8 bytes escaped as a generic `handler_error` from some of
them (#1452). Each now returns `malformed_file` (`error.path`,
`error.reason`) before any write, leaving the file on disk untouched,
and is no longer captured as an issue report. Successful responses are
unchanged.

- `delete_symbol`: a `.kicad_sym` library holding non-UTF-8 bytes now
  returns `malformed_file`, matching `rename_symbol` on the same
  library. A missing library still returns `file_not_found`, and a
  library that does not parse or is not a `(kicad_symbol_lib ...)` file
  still returns `malformed_file`, as before.
- `create_symbol`: a `library_path` that exists but holds non-UTF-8
  bytes, or does not parse, now returns `malformed_file` instead of
  `handler_error`. An absent `library_path` still creates a new
  library, and a name the library already defines still returns
  `invalid_argument`.
- `create_footprint`: with `replace_existing`, an existing output
  holding non-UTF-8 bytes now returns `malformed_file` and is not
  replaced. Without `replace_existing`, an existing output still
  returns `conflict`, and an absent output is still created.
- `register_footprint_library`, `register_symbol_library`,
  `unregister_footprint_library` and `unregister_symbol_library`: a
  library table holding non-UTF-8 bytes now returns `malformed_file`
  naming the table, instead of `handler_error`. An absent table keeps
  its meaning — registration creates it, unregistration reports the
  nickname `unchanged` — and a table whose contents do not parse, hold
  more than one entry with the requested nickname, or carry a root that
  is neither the expected table kind nor the other table kind (which is
  repaired instead) still returns `invalid_argument`. The one
  absent-table edge that changes: when Copperpour's own lock directory
  cannot be prepared, the optional read refuses as `conflict` naming
  it — the behavior every lock-reading tool has shared since #1395 —
  instead of reporting the table absent; fix the lock directory or
  `COPPERPOUR_STATE_DIR` and retry.

Callers should branch on `error.kind`: for `malformed_file`, restore a
good copy of the library or table (for example from version control or
a backup), or find and re-encode the invalid bytes as UTF-8, and retry.
Do not resave a non-UTF-8 file in KiCad without checking the diff:
KiCad 10.0.8 loads it and silently drops the text holding the invalid
byte. Denied document reads and Windows sharing violations return
`file_not_found`; check access before retrying.
