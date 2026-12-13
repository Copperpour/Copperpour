# Copper zones with each thermal and island setting

`zone_settings_kicad10.kicad_pcb` holds four copper zones written by `add_zone` with
KiCad closed, then resaved by KiCad 10.0.8. `zone_settings_kicad10.zones.ipc.bin` is
KiCad's answer to `GetItems` `KOT_PCB_ZONE` with that board open in the PCB Editor. The
tests read both to show that KiCad keeps each setting `add_zone` writes, and that its IPC
answer and its saved file list the same.

## The zones

Each zone is a 20 mm square. The file holds no fill polygons.

| Name | Net, layer | Corner (mm) | `add_zone` settings | KiCad's tokens |
|---|---|---|---|---|
| `PTH_AREA` | `GND`, F.Cu | (100, 100) | `clearance` 0.25, `min_width` 0.2, `priority` 2, `pad_connection` `thermal_pth`, `thermal_gap` 0.3, `thermal_spoke_width` 0.4, `island_removal` `area`, `min_island_area_mm2` 2.5 | `(connect_pads thru_hole_only`, `(island_removal_mode 2)`, `(island_area_min 2.5)` |
| `NONE_NEVER` | `+12V`, B.Cu | (100, 100) | `priority` 1, `pad_connection` `none`, `island_removal` `never` | `(connect_pads no`, `(island_removal_mode 1)` |
| `DEFAULTS` | `GND`, F.Cu | (130, 100) | none | `(connect_pads`, `(thermal_gap 0.5) (thermal_bridge_width 0.5)`, `(island_removal_mode 0)` |
| `AREA_DEFAULT` | `+12V`, B.Cu | (130, 100) | `island_removal` `area` | `(island_removal_mode 2)`, `(island_area_min 10)` |

The board also has a rectangular outline from (90, 90) to (190, 160) mm.

## How it was made

On Linux with KiCad 10.0.8 installed and not running, through one Copperpour session per
call: `create_project` named `zone_settings_kicad10`; `add_board_outline`; then `add_zone`
four times with the settings above, each taking the file path. The board was copied alone
into an empty directory and resaved:

```text
kicad-cli pcb upgrade --force zone_settings_kicad10.kicad_pcb
```

Every setting's token in the zones was the same before and after the resave. Nothing was
edited after it.

A copy of the resaved board, beside the project file, was then opened in `pcbnew` with the
API server enabled, and asked over its IPC socket for `GetItems` `KOT_PCB_ZONE` on that
board. The capture is the `GetItemsResponse` it answered, the bytes of the reply's
`Any.value`, unchanged. It holds the zones' UUIDs, names, net names and settings, and no
path.

## Tests using this fixture

`crates/copperpour-tools-pcb/src/tools/pcb_board_zones.rs`:
`the_live_and_saved_readings_of_a_board_agree_on_each_zone` and
`kicad_keeps_each_zone_setting_add_zone_writes`.
