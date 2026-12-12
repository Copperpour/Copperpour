### `get_project_info` refuses an unreadable or malformed project file by kind (patch release)

`get_project_info` used to return a generic `handler_error` when the `.kicad_pro`
file could not be read or parsed. A file that is not valid JSON, is not UTF-8, or
whose JSON root is not an object now returns `malformed_file` (`error.path`,
`error.reason` starting `malformed_json:`, `not_a_project:`, or the UTF-8 read
error). A path that exists but cannot be read, for example because permission
is denied, returns `file_not_found` with the read error in the message, as
does a path that does not resolve because it loops through a symbolic link.
A directory passed as `path`, and a `path` containing a NUL byte, return
`invalid_argument` on `path`. A missing file still returns `file_not_found`.
A UTF-8 BOM, which KiCad's own JSON parser skips, is now also accepted and
reports the project version instead of failing. No file is changed in any of
these cases; fix or restore the project file, then retry.
