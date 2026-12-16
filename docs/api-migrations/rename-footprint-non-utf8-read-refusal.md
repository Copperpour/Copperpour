### `rename_footprint` names a non-UTF-8 footprint file as `malformed_file` (patch release)

`rename_footprint` returned a generic `handler_error`, captured as an issue
report, when the footprint file it renames held non-UTF-8 bytes (#1508). It now
returns `malformed_file` with that file's path (`error.path`) and the reason
(`error.reason`), before any rename or write, and leaves the library as it was.
This also applies when it finishes an interrupted case-only rename, where that
file already has the new name. If reading the footprint file fails because it
is not found, the tool now returns `file_not_found` instead of `handler_error`.
Successful responses are unchanged.

Callers should branch on `error.kind`: for `malformed_file`, restore a good copy
of the footprint (for example from version control or a backup), or re-encode
the invalid bytes as UTF-8, and retry.
