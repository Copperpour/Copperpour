### `get_component_list` takes `references` and `sheet_name`, and names each row's sheet (minor release)

Each row of `get_component_list` now carries `sheet_name`: the path of the sheet its
footprint's symbol is on, as `update_pcb_from_schematic` gives it (`/`, `/child/`,
`/child/grandchild/`), or null for a footprint with no symbol. Rows stay in board order.
Two optional arguments narrow the list. `references` lists only the footprints named,
every footprint a shared reference names, and refuses a reference not on the board.
`sheet_name` lists the footprints on that sheet and on every sheet below it, never one
with no symbol; a path given without its closing `/` is read with it, and a sheet no
footprint is on is refused. Given both, a footprint must meet both. Each refusal is
`invalid_argument`.
