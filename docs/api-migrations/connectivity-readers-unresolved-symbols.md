### Connectivity readers refuse a sheet with an unresolved symbol (minor release)

`get_component_nets`, `get_connected_items`, `get_net_components` and
`find_single_pin_nets` now refuse with `malformed_file` when a placed symbol on
the sheet has no definition in its `lib_symbols`, as `get_net_connections`
already did. Such a symbol contributes no pins, and an unresolved power symbol
can leave a pin's net unnamed, so the answer came back short or empty with
nothing to say so: `get_component_nets` gave the component `pins: []`. The
reason names each unresolved symbol, for example `R1 (lib_id 'Device:R')`. Fix
the sheet in KiCad (Tools > Update Symbols from Library, or restore the library
the symbol came from), then ask again.

`find_single_pin_nets` checks the project's other sheets the same way: when one
of them has an unresolved symbol, it no longer counts that sheet's pins, and the
answer falls back to the per-sheet result with `cross_sheet_unverified` set, as
when the project cannot be read.
