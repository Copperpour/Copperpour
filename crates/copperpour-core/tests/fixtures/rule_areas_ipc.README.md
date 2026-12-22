# `rule_areas_*`

Five stock footprints with rule areas, and eight KiCad 10 and three KiCad 11
`kiapi.board.types.FootprintInstance` messages, serialised exactly as KiCad's
IPC API sent them for those footprints placed by KiCad itself on a 4-layer
board. The tests in `tools/rule_area_tests.rs` build the same footprints from
the library and require the rule areas KiCad holds (#1047).

| Footprint (stock file, byte for byte) | Rule area | Captures |
|---|---|---|
| `Symbol:LayerMarker_2_3.81x2.54mm_TextH1mm_P1.27mm` (`rule_areas_layer_marker_kicad10.kicad_mod`) | `*.Cu`, empty name, no uuid, legacy `(net 0)` | MK1 F.Cu 0° (`_front_0_ipc.bin`), MK2 B.Cu 90° (`_back_90_ipc.bin`) |
| `MountingHole:ToolingHole_1.152mm` (`rule_areas_tooling_hole_kicad10.kicad_mod`) | all 32 copper layers by name, footprints not allowed, a circle as a polygon | H1 F.Cu 90°, H2 B.Cu 0° |
| `Oscillator:Oscillator_SMD_SeikoEpson_TG2520SMN-xxx-xxxxxx-4Pin_2.5x2.0mm` (`rule_areas_oscillator_kicad10.kicad_mod`) | `F.Cu` and `F.SilkS` | Y1 F.Cu 0°, Y2 B.Cu 90° |
| `Connector:Tag-Connect_TC2030-IDC-NL_2x03_P1.27mm_Vertical` (`rule_areas_tag_connect_kicad10.kicad_mod`) | full hatching | J1 F.Cu 90° |
| `Connector_Hirose:Hirose_DF57H-2P-1.2V_1x02_P1.2mm_Socket` (`rule_areas_hirose_kicad10.kicad_mod`) | `F.Cu`, named `keepout`, pads allowed | J2 B.Cu 0° |

Positions: MK1 100/100, MK2 110/100, H1 120/100, H2 130/100, Y1 100/120,
Y2 110/120, J1 120/120, J2 130/120 mm. A B.Cu footprint was placed at the
angle shown and then flipped.

## What the captures show

- Each rule area is `ZT_RULE_AREA` with its outline in board coordinates, its
  keepouts, `PRST_SHEET_NAME` and an empty placement source, and its border
  style and pitch.
- On a 4-layer board, both `*.Cu` and the 32 copper layers by name are
  `F.Cu`, `B.Cu`, `In1.Cu` and `In2.Cu`: KiCad keeps a zone's enabled layers
  when it saves the board (`PCB_IO_KICAD_SEXPR::format( const ZONE* )`), and
  the board was saved and loaded before the capture. Non-copper layers stay
  (`F.SilkS`).
- On the back, every point is mirrored about the footprint and every layer
  flipped (`B.Cu`, `B.SilkS`).
- KiCad reports an empty `filled_polygons` entry for each layer, and
  `filled: false`; the refresh compares rule areas without them, and without
  the id and the parent KiCad assigns (`normalized_items`).

## Provenance

| | |
|---|---|
| KiCad | 10.0.8; the board from its Python on Windows 11, the captures from its PCB editor in WSL (Ubuntu 26.04, KiCad 10.0.8 from the PPA) |
| Source board | a scratch board made with pcbnew Python from the stock library: `NewBoard`, `SetCopperLayerCount(4)`, then per footprint `FootprintLoad`, `SetFPID`, `SetReference`, `SetPosition`, `SetOrientationDegrees`, `Add`, and `Flip(position, FLIP_DIRECTION_TOP_BOTTOM)` for the B.Cu ones; `SaveBoard` |
| Transport | the PCB editor opened the board with the API on; `GetItems` for `KOT_PCB_FOOTPRINT`, each item's `Any.value` written as is |
| Captured | 2026-12-01 |

| File | SHA-256 (first 16) | Bytes |
|---|---|---|
| `rule_areas_layer_marker_kicad10.kicad_mod` | `9a7c4f46834816ba` | 1772 |
| `rule_areas_tooling_hole_kicad10.kicad_mod` | `948c02c1b424fef3` | 3261 |
| `rule_areas_oscillator_kicad10.kicad_mod` | `112eda5243b05515` | 5216 |
| `rule_areas_tag_connect_kicad10.kicad_mod` | `179156b6af7a42f4` | 4676 |
| `rule_areas_hirose_kicad10.kicad_mod` | `54646c3920e2c65e` | 4495 |
| `rule_areas_layer_marker_front_0_ipc.bin` | `4cd2c4f7609fed81` | 1836 |
| `rule_areas_layer_marker_back_90_ipc.bin` | `224e463e0e7520d4` | 1922 |
| `rule_areas_tooling_hole_front_90_ipc.bin` | `5b5547e488b4ed2f` | 2329 |
| `rule_areas_tooling_hole_back_0_ipc.bin` | `2d97748cbbbceb70` | 2321 |
| `rule_areas_oscillator_front_0_ipc.bin` | `414e51df061a60f7` | 5308 |
| `rule_areas_oscillator_back_90_ipc.bin` | `86ecb8fb8658bc98` | 5390 |
| `rule_areas_tag_connect_front_90_ipc.bin` | `72908767267d16cd` | 5591 |
| `rule_areas_hirose_back_0_ipc.bin` | `45e62c8afaece9e4` | 6245 |

## KiCad 11

Three more messages hold the oscillator as KiCad 11.0.0-rc1 sent it
(`rule_areas_oscillator_*_kicad11_ipc.bin`, #1680). KiCad 11 gives a footprint
zone's outline in the footprint's frame, not in board coordinates
(`ZONE::Serialize` packs the outline as it is stored; `ZONE::GetBoardOutline`
places it). Every other child is in board coordinates as before.

| Capture | Placed at | First outline point sent | Same point in the KiCad 10.0.9 file |
|---|---|---|---|
| Y2 (`_back_90`) | 110/120 mm, 90°, then flipped to B.Cu | -0.15/1.3 | 108.7/119.85 |
| Y3 (`_front_90`) | 100/140 mm, F.Cu, 90° | -0.15/-1.3 | 98.7/140.15 |
| Y4 (`_front_30`) | 120/140 mm, F.Cu, 30° | -0.15/-1.3 | 119.220096/138.949167 |

The board was built as below with KiCad 10.0.9's Python on Linux and opened by
`kicad-cli api-server` of the `kicad/kicad:11.0.0-rc1` Docker image on
2026-12-22; `GetItems` gave the messages.

| File | SHA-256 (first 16) | Bytes |
|---|---|---|
| `rule_areas_oscillator_back_90_kicad11_ipc.bin` | `28170e529f814ac4` | 5450 |
| `rule_areas_oscillator_front_90_kicad11_ipc.bin` | `44a0929b9e31294d` | 5449 |
| `rule_areas_oscillator_front_30_kicad11_ipc.bin` | `6968cd3d55c99a65` | 5449 |

The `.kicad_mod` files are the stock files of the Windows installer, byte for
byte (CRLF as installed).

Redaction: none needed. The printable strings are UUIDs, the stock
descriptions, keywords, generator names, datasheet URLs, the texts `KEEPOUT` and
`keepout`, and the stock 3D model paths `${KICAD10_3DMODEL_DIR}/...`.

## Regenerating

Build the board with KiCad's Python (`bin\python.exe` on Windows) as above,
open it in the PCB editor with the API enabled and write `GetItems` for
footprints, one file per item's `Any.value`. New captures differ in their
UUIDs only.
