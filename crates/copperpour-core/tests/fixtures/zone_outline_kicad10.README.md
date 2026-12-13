# Copper zones with a hole and an arc

`zone_outline_kicad10.kicad_pcb` holds three copper zones written by `add_zone` with
KiCad closed, two of them then given a hole and an arc, and the board resaved by KiCad
10.0.8. `zone_outline_kicad10.zones.ipc.bin` is KiCad's answer to `GetItems`
`KOT_PCB_ZONE` with that board open in the PCB Editor. The tests read both to show that
`list_zones` gives each outline, and that KiCad's IPC answer and its saved file give the
same one.

## The zones

| Name | Net, layer | Outline (mm) |
|---|---|---|
| `PLAIN` | `GND`, F.Cu | the square (100, 100) to (120, 120) |
| `HOLE` | `GND`, B.Cu | the same square, with the hole (105, 105) to (115, 115) |
| `ROUNDED` | `+12V`, F.Cu | (130, 100), (150, 100), an arc from (150, 115) through (148.535534, 118.535534) to (145, 120), and (130, 120) |

The file holds no fill polygons. The board also has a rectangular outline from (90, 90)
to (190, 160) mm.

## How it was made

On Linux with KiCad 10.0.8 installed and not running, through one Copperpour session per
call: `create_project` named `zone_outline_kicad10`; `add_board_outline`; then `add_zone`
three times, each with the name, net, layer and the outline's four corners above and no
other setting, each taking the file path.

The board, beside its project file, was then edited by a script: after `HOLE`'s
`(polygon (pts …))` a second `(polygon (pts (xy 105 105) (xy 115 105) (xy 115 115)
(xy 105 115)))`, which KiCad reads as a hole in the first
(`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr_parser.cpp:8435-8437`, KiCad 10.0.8), and
in `ROUNDED` the corner `(xy 150 120)` replaced by `(arc (start 150 115)
(mid 148.535534 118.535534) (end 145 120))`. The board was copied alone into an empty
directory and resaved:

```text
kicad-cli pcb upgrade --force zone_outline_kicad10.kicad_pcb
```

The resave kept the hole and the arc as written. Nothing was edited after it.

A copy of the resaved board, beside the project file, was then opened in `pcbnew` with the
API server enabled, and asked over its IPC socket for `GetItems` `KOT_PCB_ZONE` on that
board. The capture is the `GetItemsResponse` it answered, the bytes of the reply's
`Any.value`, unchanged. It holds the zones' UUIDs, names, net names, settings and
outlines, and no path.

## Tests using this fixture

`crates/copperpour-tools-pcb/src/tools/pcb_board_zones.rs`:
`the_live_and_saved_readings_of_a_board_agree_on_each_zone`,
`each_zone_gives_its_outline_on_request`, `several_outlines_come_back_as_polygons`,
`an_outline_that_cannot_be_read_reads_null`, `a_zone_with_no_outline_lists_no_polygons`,
`include_outline_must_be_a_boolean` and `a_zone_is_added_again_from_its_own_row`.
