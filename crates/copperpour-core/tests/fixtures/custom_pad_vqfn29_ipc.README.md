# `custom_pad_vqfn29_*_ipc.bin`

Two `kiapi.board.types.FootprintInstance` messages, serialised exactly as KiCad's IPC API
sent them, for the stock `Package_DFN_QFN:Texas_RQM0029A_VQFN-29_4x4mm_P0.4mm` (U1). Its
four custom pads each have a `gr_poly` primitive of 157 points whose last repeats its
first (`pad_primitives_vqfn29_kicad10.kicad_mod`). The refresh's tests use them for #1288:
KiCad's parity check counts a polygon's vertices first, the repeated point included
(`primitiveNeedsUpdate`, `pcbnew/drc/drc_test_provider_library_parity.cpp`).

| File | U1 as KiCad holds it | Custom pad polygons | `FootprintNeedsUpdate` |
|---|---|---|---|
| `custom_pad_vqfn29_156_points_ipc.bin` | placed before #1216, saved, reopened | 4 of 156 points | true; DRC `lib_footprint_mismatch` |
| `custom_pad_vqfn29_refreshed_ipc.bin` | the same board after `update_footprints_from_library` with #1288, saved, reopened | 4 of 157 points | false; no mismatch |

Only U1 is stored: U2 and the triangle were on the board for other checks of the same run
and are not used here.

## Provenance

| | |
|---|---|
| KiCad | 10.0.8, Ubuntu 26.04 in WSL 2 (KiCad's PPA), on a virtual display |
| Board | An empty 2-layer board made with KiCad's Python, with the stock VQFN-29 and `Package_TO_SOT_SMD:SOT-583-8` copied byte for byte from KiCad's stock library into project libraries. The tests compare with `pad_primitives_vqfn29_kicad10.kicad_mod`, KiCad's resave of the same stock footprint (`pad_primitives_kicad10.README.md`) |
| First capture | U1 (VQFN-29) and U2 (SOT-583-8) placed live with `place_component`, and a triangle with `import_svg_logo`, by Copperpour 0.18.0 (`26eb5bf5`, before #1216: it sent the primitives closed, so KiCad dropped the repeated point), then `save_project`; the saved file opened fresh in pcbnew |
| Second capture | That saved board opened fresh, `update_footprints_from_library` applied with #1288's comparison (the repeated closing point counted), `save_project`, and the saved file opened fresh again |
| Transport | `GetItems` for `KOT_PCB_FOOTPRINT` over the running pcbnew's IPC socket, each item's `Any.value` written as is |
| KiCad's verdict | `FOOTPRINT::FootprintNeedsUpdate` against the project library with KiCad's Python, and `kicad-cli pcb drc`, on each saved file |
| Captured | 2026-12-10 |

| File | SHA-256 (first 16) | Bytes |
|---|---|---|
| `custom_pad_vqfn29_156_points_ipc.bin` | `e8afea0d2f64fd6b` | 25879 |
| `custom_pad_vqfn29_refreshed_ipc.bin` | `81921f6547e7d434` | 25969 |
