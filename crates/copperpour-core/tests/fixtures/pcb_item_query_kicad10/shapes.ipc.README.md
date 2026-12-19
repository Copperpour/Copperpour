# shapes.ipc.bin

KiCad 10.0.8's `GetItemsResponse` to `GetItems KOT_PCB_SHAPE`, byte for byte (the
reply's `Any.value`), with `pcb_item_query_kicad10.kicad_pcb` open in the PCB Editor:
the board's seven graphics, in KiCad's order: the segment on F.Cu, the filled triangle,
the unfilled polygon, the unfilled circle, the filled rounded rectangle, the hatched
rectangle (sent unfilled) and the polygon with an arc node. Their UUIDs and geometry
are in the table of README.md.

How it was made is in `README.md`: the board was made through the IPC API, saved by
KiCad, closed and opened again, and this answer was read from the open board.
