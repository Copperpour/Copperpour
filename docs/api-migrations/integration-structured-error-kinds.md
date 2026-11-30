### JLCPCB catalog and datasheet tools return structured errors (minor release)

`search_jlcpcb_parts`, `get_jlcpcb_part`, `list_jlcpcb_categories`, and
`suggest_jlcpcb_alternatives` return `file_not_found` when the selected catalog
path is missing or is not a regular file. Read `error.path` and
`error.absolute_path` to identify the catalog. If the server cannot resolve any
catalog path, both fields are empty. Set `jlcpcb_db_path` or run
`download_jlcpcb_database` when the default path is available.

`get_jlcpcb_database_stats` also returns `file_not_found` with empty paths when
the server cannot resolve a catalog path. It still reports a successful
`exists: false` for a resolved path with no catalog file. Catalog query failures
that previously returned `handler_error` keep that kind.

`get_jlcpcb_part` returns `invalid_argument` with `error.field: "lcsc_id"` when
the catalog has no row for the supplied ID. Use an ID from the selected catalog.
`get_datasheet_url` returns the same kind and field when neither `lcsc_id` nor
`mpn` is supplied. Retry with either identifier.

Read the previous diagnostic in `message` inside the JSON error text content.
The affected calls retain MCP's `isError: true`.
