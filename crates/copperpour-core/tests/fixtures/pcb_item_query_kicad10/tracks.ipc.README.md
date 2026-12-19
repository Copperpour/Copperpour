# tracks.ipc.bin

KiCad 10.0.8's `GetItemsResponse` to `GetItems KOT_PCB_TRACE`, byte for byte (the
reply's `Any.value`), with `pcb_item_query_kicad10.kicad_pcb` open in the PCB Editor:
the one track, `8c68083f-d9ab-466b-acae-fc2d81996dea`, on F.Cu, on no net.

How it was made is in `README.md`: the board was made through the IPC API, saved by
KiCad, closed and opened again, and this answer was read from the open board.
