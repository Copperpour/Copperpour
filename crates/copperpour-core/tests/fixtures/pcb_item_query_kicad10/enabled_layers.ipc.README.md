# enabled_layers.ipc.bin

KiCad 10.0.8's `BoardEnabledLayersResponse` to `GetBoardEnabledLayers`, byte for byte
(the reply's `Any.value`), with `pcb_item_query_kicad10.kicad_pcb` open in the PCB
Editor: the board's enabled layers.

How it was made is in `README.md`: the board was made through the IPC API, saved by
KiCad, closed and opened again, and this answer was read from the open board.
