# `extruded_body_kicad11.kicad_pcb` and `extruded_body_kicad11.ipc.bin`

Two footprints with a KiCad 11 extruded 3D body, and KiCad 11's `GetItems` answer for them.
Used by `unread_fields_test.rs` and by `live_unread_field_tests.rs` in `copperpour-core`
([#1903](https://github.com/Copperpour/Copperpour/issues/1903)).

| Footprint | Side and rotation | Body |
|---|---|---|
| R1 | `F.Cu`, 0° | outline from `F.Fab` |
| R2 | `B.Cu`, 30° | outline from `B.Fab` |

Both bodies are 1.25 mm high with a 0.2 mm gap, offset by (0.5, -0.25, 0.1) and turned by
15° about Z, all relative to the footprint.

## The board

Two stock `R_0603_1608Metric` footprints, without 3D models, and the board outline were
placed with KiCad 10.0.9's `pcbnew` Python module. The `(model (type extruded) …)` blocks
were added to that file, and KiCad 11.0.0-rc1 rewrote it:

```sh
kicad-cli pcb upgrade --force extruded_body_kicad11.kicad_pcb
```

## The capture

KiCad 11.0.0-rc1, image `kicad/kicad:11.0.0-rc1`, with `kicad-cli api-server` holding a copy
of the board. The file is an encoded `kiapi.common.commands.GetItemsResponse` with the
footprints as KiCad sent them and no header. To write it again, with the copy open:

```sh
KICAD_API_SOCKET=<socket> COPPERPOUR_CAPTURE_IPC_FIXTURE=1 \
cargo test -p copperpour-ipc --test unread_fields_test -- --ignored kicad_11_keeps_an_extruded
```

The test moves and turns both footprints in the open copy, and KiCad's board text then has
the same two bodies. It does not save the board.
