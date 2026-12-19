# item_boxes.ipc.bin

KiCad 10.0.8's `GetBoundingBoxResponse` to `GetBoundingBox with BBM_ITEM_ONLY`, byte
for byte (the reply's `Any.value`), with `pcb_item_query_kicad10.kicad_pcb` open in
the PCB Editor: KiCad's box of the 11 items of the captures above (the seven graphics,
two points, the dimension and the track) in UUID order, then of the group.

How it was made is in `README.md`: the board was made through the IPC API, saved by
KiCad, closed and opened again, and this answer was read from the open board.
