### KiCad files nested deeper than 256 lists are refused (patch release)

`parse_sexp` and the schematic editor's parser, which read whole KiCad files for the
tools, now stop at a list nested deeper than 256 levels with a parse error at the
offset of its `(`. Each tool reports it as it reports any other file it cannot parse.
`get_symbol_info` and `list_symbols_in_library` now report a library they cannot
parse, too deep or otherwise, as `malformed_file` instead of `handler_error`, so they
no longer file a bug report. Before,
such a file parsed up to about 1,500 levels on a 1 MiB stack and, past that,
overflowed the stack and ended the server (#1291). KiCad 10.0's own files nest at most
9 levels, so no file KiCad writes is affected; callers need not change anything.
