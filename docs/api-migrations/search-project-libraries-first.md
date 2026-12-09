### Library searches read the project's libraries first (minor release)

`search_symbols` and `search_footprints` now search the project's library table before the
global one, in the project table's order. Before, `search_symbols` searched the global
libraries first and stopped at `limit`, so for a common query KiCad's stock libraries
filled the result and the project's symbols never appeared. `search_footprints` read only
the global `fp-lib-table` and never found a footprint in a project library (#1311).

`search_footprints` takes `project_dir`, as `search_symbols` does, defaulting to the
configured project. Both searches take one row per nickname, the project's over the global
one, and leave out a library whose winning row is `(disabled)`; for `search_footprints`
both are new. Callers that relied on the global libraries coming first should read the
`library` of each result instead of its position. KiCad's own library list still keeps
the global rows first; only the search order changes. Reading or placing a footprint by
`Library:Footprint` resolves its library as before, a disabled one included.
