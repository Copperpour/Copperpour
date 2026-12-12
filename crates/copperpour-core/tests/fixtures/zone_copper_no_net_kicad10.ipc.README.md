# `zone_copper_no_net_kicad10.ipc.bin`

KiCad 10.0.8's `GetItemsResponse` (the file is its `Any.value`) for `GetItems` with
`KOT_PCB_ZONE` on a board that holds one copper zone on no net: 305 bytes, one zone of
type `ZT_COPPER` on F.Cu, UUID `6c1aa521-193e-40fe-925b-be5e40246a12`, no name, one
outline of four points (150, 100), (156, 100), (156, 104), (150, 104) mm, no cutout, not
filled. The message names no net.

## How it was made

KiCad 10.0.8 (`kicad-cli version` printed `10.0.8` in the same run), `pcbnew` under Xvfb
with the API enabled.

1. A scratch copy of
   `crates/copperpour-ipc/tests/fixtures/four_layer_stackup_kicad10.kicad_pcb`, which
   holds no zone, was opened.
2. A copper `Zone` on `BL_F_Cu` with no net was created through the API (`CreateItems`)
   and the board saved (`SaveDocument`). The saved file holds `(zone (layer "F.Cu")
   (uuid ...))` with no `(net ...)`.
3. `pcbnew` was closed and the saved copy opened in a new one, which sent this answer,
   written unchanged.
