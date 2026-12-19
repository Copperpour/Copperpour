### `find_component`, `get_component_list`, `get_nets_list`, `query_traces`, `query_vias` and `list_board_footprint_graphics` report `sources` and `source_evidence` (minor release)

These six read only the board open in KiCad. Each answer now carries `sources`, naming
its domain as `"ipc"`, and `source_evidence`, whose `board_state` is `"ipc"`, as other
board reads do ([#1692](https://github.com/Copperpour/Copperpour/issues/1692)):

- `find_component`: `sources: { "component": "ipc" }`
- `get_component_list`: `sources: { "components": "ipc" }`
- `get_nets_list`: `sources: { "nets": "ipc" }`
- `query_traces`: `sources: { "traces": "ipc" }`
- `query_vias`: `sources: { "vias": "ipc" }`
- `list_board_footprint_graphics`: `sources: { "graphics": "ipc" }`

No existing key changes.
