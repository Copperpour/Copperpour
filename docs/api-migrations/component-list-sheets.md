### `get_component_list` takes `references`, `sheet_name` and `output`, and names each row's sheet (minor release)

Each row of `get_component_list` now carries `sheet_name`: the path of the sheet its
footprint's symbol is on, as `update_pcb_from_schematic` gives it (`/`, `/child/`,
`/child/grandchild/`), or null for a footprint with no symbol. Rows stay in board order.
Three optional arguments narrow the list or move it to a file. `references` lists only
the footprints named, every footprint a shared reference names, and refuses a reference
not on the board. `sheet_name` lists the footprints on that sheet and on every sheet
below it, never one with no symbol; a path given without its closing `/` is read with
it, and a sheet no footprint is on is refused. Given both, a footprint must meet both.
`output` writes the whole response JSON to a file and the answer then carries `count`
alone; it is refused before the board is read where `run_drc` refuses its report path.
Each refusal is `invalid_argument`. A destination that changes during the call fails at
the write as a `conflict`, and a write that may have replaced the file as
`mutation_outcome_uncertain`: inspect the file before calling again.

Since `output` can write a file, `get_component_list` has moved from `call_tool`'s
read-only tools to the others: through `call_tool` it now runs only when the server sets
`call_tool_allow_writes = true`. Call it under its own name otherwise.
