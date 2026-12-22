# `route_pad_to_pad_1711*`

A board built from KiCad's stock 0603 footprints, and KiCad 10.0.9's own IPC answers for
it, for `route_pad_to_pad`'s copper check
([#1711](https://github.com/Copperpour/Copperpour/issues/1711)). The tests in
`crates/copperpour-tools-pcb/src/tools/pcb_routing/tests/route_pad_to_pad_copper_tests.rs`
serve them.

`route_pad_to_pad_1711.kicad_pcb` holds four groups, all on F.Cu, with made-up nets (mm):

| Group | Footprints and copper | Route the tests take |
|---|---|---|
| A | R1 `Resistor_SMD:R_0603_1608Metric` at (106, 107.5), pad 1 `NET_IN`, pad 2 `NET_LED`; D1 `LED_SMD:LED_0603_1608Metric` at (114, 107.5), pad 1 `GND`, pad 2 `NET_LED` | R1 pad 2 to D1 pad 2: one straight track across D1 pad 1, the issue's reproduction; R1 pad 2 to D1 pad 1: an end pad on another net |
| B | R2 at (106, 117.5), pad 1 `NET_B_IN`, pad 2 `NET_B`; R3 at (110, 122.5), pad 1 `NET_B`, pad 2 `NET_B_OUT`; a `GND` track (108, 116)-(108, 119), 0.25 wide | R2 pad 2 to R3 pad 1: the track crosses only the L drawn horizontal first |
| C | R4 at (106, 130), pad 1 `NET_C_IN`, pad 2 `NET_C`; R5 at (110, 135), pad 1 `NET_C`, pad 2 `NET_C_OUT`; `GND` through vias, 0.6 mm with a 0.3 mm drill, at (108, 130) and (106.825, 133) | R4 pad 2 to R5 pad 1: one via on each L |
| D | R6 at (106, 142.5), pad 1 `NET_D_IN`, pad 2 `NET_D`; R7 at (110, 147.5), pad 1 `NET_D`, pad 2 no net | R6 pad 2 to R7 pad 1: clear; R6 pad 2 to R7 pad 2: an end pad with no net |

Every resistor is `Resistor_SMD:R_0603_1608Metric`, at 0°.

| File | Message | Request |
|------|---------|---------|
| `route_pad_to_pad_1711_footprints.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_FOOTPRINT` |
| `route_pad_to_pad_1711_tracks.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_TRACE` |
| `route_pad_to_pad_1711_vias.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_VIA` |
| `route_pad_to_pad_1711_arcs.ipc.bin` | `GetItemsResponse` (no items) | `GetItems` `KOT_PCB_ARC` |
| `route_pad_to_pad_1711_nets.ipc.bin` | `NetsResponse` | `GetNets` |
| `route_pad_to_pad_1711_enabled_layers.ipc.bin` | `BoardEnabledLayersResponse` | `GetBoardEnabledLayers` |
| `route_pad_to_pad_1711_presence.ipc.bin` | `PadstackPresenceResponse` | `CheckPadstackPresenceOnLayers`: every pad and both vias, on F.Cu and B.Cu |
| `route_pad_to_pad_1711_pad_polygons_F_Cu.ipc.bin` | `PadShapeAsPolygonResponse` | `GetPadShapeAsPolygon`: every pad on F.Cu |
| `route_pad_to_pad_1711_pad_polygons_B_Cu.ipc.bin` | `PadShapeAsPolygonResponse` | the same on B.Cu |
| `route_pad_to_pad_1711_footprint_boxes.ipc.bin` | `GetBoundingBoxResponse` | `GetBoundingBox` of every footprint, `BBM_ITEM_ONLY` |

Each `.ipc.bin` is the `Any.value` of KiCad's response message, byte for byte. Requests
named their items in KIID order. Nothing was rebuilt or edited after capture.

## Provenance

| | |
|---|---|
| KiCad | 10.0.9: the board built with its `pcbnew` Python on Windows 11, the answers captured from its PCB Editor on Ubuntu 26.04 (WSL, the `kicad/kicad-10.0-releases` PPA) |
| Board | A new board (`NewBoard`): each footprint loaded with `FootprintLoad` from KiCad's stock library as installed, its library id set with `SetFPID`, its reference and position set, its pads put on the nets above with `SetNet`; a `PCB_TRACK` and two `PCB_VIA`s (`VIATYPE_THROUGH`, `SetLayerPair(F_Cu, B_Cu)`, `SetWidth`, `SetDrill`) added on `GND`; saved with `SaveBoard`. KiCad on Windows wrote it with CRLF line endings; it is stored with LF, otherwise unchanged |
| Board SHA-256 | `7edfe5c8b21fdf7cbdcaa49c86c2ee24395be75abce327a426057e5e7128740e` (`route_pad_to_pad_1711.kicad_pcb`) |
| Transport | The PCB Editor's IPC socket, with the board open and unchanged, read-only |
| Captured | 2026-12-21 |

## Redaction

Nothing was removed. The messages hold the stock library's strings (`Resistor_SMD`,
`LED_SMD`, their descriptions and fields, `KiLib_Generator`, the `${KICAD10_3DMODEL_DIR}` model paths), the
references, the made-up net names, protobuf type URLs and KIIDs. They hold no board path,
username or hostname.

## Regenerating them

Build the board with KiCad's Python as above, from the positions and nets in the table.
Open it in the PCB Editor with the API enabled and, without changing anything, send each
request in the table for that board; write each response message's serialized bytes
unchanged. The KIIDs will differ; the tests name the via at (108, 130) by its KIID.
