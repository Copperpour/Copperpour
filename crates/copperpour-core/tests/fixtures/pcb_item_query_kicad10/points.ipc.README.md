# points.ipc.bin

KiCad 10.0.8's `GetItemsResponse` to `GetItems KOT_PCB_POINT`, byte for byte (the
reply's `Any.value`), with `pcb_item_query_kicad10.kicad_pcb` open in the PCB Editor:
the two board reference points, `068fb9e8-ff9d-488c-ba79-fe23ff7d4c8f` (in the group)
and `910ad21f-1851-459d-9d19-28d0d01e0ff7` (in none).

How it was made is in `README.md`: the board was made through the IPC API, saved by
KiCad, closed and opened again, and this answer was read from the open board.
