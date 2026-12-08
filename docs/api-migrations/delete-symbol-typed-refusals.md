### `delete_symbol` refuses an absent symbol or library by kind (minor release)

`delete_symbol` used to return a generic `handler_error` when `library_path` did not
exist, did not parse, or held no symbol named `symbol_name`. A missing library now
returns `file_not_found` (`error.path`, `error.absolute_path`). A library that does not
parse, a file whose root is not `kicad_symbol_lib` (a footprint or schematic named by
mistake), and a library followed by stray content such as an extra `)` return
`malformed_file`. An absent symbol returns `invalid_argument` with `error.field`
`symbol_name` and an `error.reason` naming the library, as `get_symbol_info` does, and
pointing to `list_symbols_in_library`. All three are refused before any write and leave
the library untouched. A missing or malformed `symbol_name` argument is also
`invalid_argument` on that field, so tell the two apart by `error.reason` before
treating the symbol as absent.
