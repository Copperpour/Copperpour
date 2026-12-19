# groups.ipc.bin

KiCad 10.0.8's `GetItemsResponse` to `GetItems KOT_PCB_GROUP`, byte for byte (the
reply's `Any.value`), with `pcb_item_query_kicad10.kicad_pcb` open in the PCB Editor:
the one group, `35d68e18-d5d8-4773-a5a6-df1e546e5656`, named point_and_track,
whose items are the point `068fb9e8-ff9d-488c-ba79-fe23ff7d4c8f` and the track
`8c68083f-d9ab-466b-acae-fc2d81996dea`.

How it was made is in `README.md`: the board was made through the IPC API, saved by
KiCad, closed and opened again, and this answer was read from the open board.
