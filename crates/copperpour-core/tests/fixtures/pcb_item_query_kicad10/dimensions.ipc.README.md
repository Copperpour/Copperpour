# dimensions.ipc.bin

KiCad 10.0.8's `GetItemsResponse` to `GetItems KOT_PCB_DIMENSION`, byte for byte (the
reply's `Any.value`), with `pcb_item_query_kicad10.kicad_pcb` open in the PCB Editor:
the one aligned dimension, `dcc38b4e-2f85-4448-85ea-779f105e573a`.

How it was made is in `README.md`: the board was made through the IPC API, saved by
KiCad, closed and opened again, and this answer was read from the open board.
