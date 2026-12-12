# `zone_graphical_kicad10.ipc.bin`

KiCad 10.0.8's `GetItemsResponse` (the file is its `Any.value`) for `GetItems` with
`KOT_PCB_ZONE` on a board that holds one zone on F.SilkS: 289 bytes, one zone of type
`ZT_GRAPHICAL`, UUID `6dfd90bb-41a5-402e-8389-0d1e1490fe66`, no name, one outline of four
points (150, 100), (156, 100), (156, 104), (150, 104) mm, no cutout, not filled.

## How it was made

KiCad 10.0.8 (`kicad-cli version` printed `10.0.8` in the same run), `pcbnew` under Xvfb
with the API enabled.

1. A scratch copy of
   `crates/copperpour-ipc/tests/fixtures/four_layer_stackup_kicad10.kicad_pcb`, which
   holds no zone, was opened.
2. A `Zone` on `BL_F_SilkS` was created through the API (`CreateItems`) and the board
   saved (`SaveDocument`). The saved file holds `(zone (layer "F.SilkS") (uuid ...))`
   with no net.
3. `pcbnew` was closed and the saved copy opened in a new one, which sent this answer,
   written unchanged.

KiCad's parser gives a zone on no copper layer the unconnected net
(`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr_parser.cpp:8588-8591`), which the message
carries as a net of no name, and `ZONE::Serialize` sends the type `ZT_GRAPHICAL` for a
zone on no copper layer (`pcbnew/zone.cpp:262-265`).
