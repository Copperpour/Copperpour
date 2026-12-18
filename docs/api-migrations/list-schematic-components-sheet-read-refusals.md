### `list_schematic_components` refuses unreadable sheets by kind (patch release)

`list_schematic_components` returned the generic `handler_error` when it could
not find or parse the sheet (#1419). A schematic that cannot be found now
returns `file_not_found` (with `path` and `absolute_path`); check the path and
retry. A directory given as the schematic now returns `invalid_argument`
naming the `schematic` field; pass a file instead. A schematic that is not
valid UTF-8 or does not parse now returns `malformed_file` with the reason;
restore a good copy of the sheet and retry. A parseable file that is not a
`(kicad_sch ...)` document, such as a board, also returns `malformed_file`;
before, it was listed as a sheet with no components. When Copperpour's
document lock directory cannot be prepared, the call now returns `conflict`
naming that directory, as `list_schematic_wires` and the component placers
do; fix the directory or `COPPERPOUR_STATE_DIR` and retry. Denied sheet reads
and Windows sharing violations return `file_not_found`; check access before
retrying. Responses for valid schematics are unchanged.
