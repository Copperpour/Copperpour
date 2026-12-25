# `kicad11_only_fields.kicad_pcb` and `kicad11_only_fields.ipc.bin`

A board with data only KiCad 11 has, and KiCad 11's `GetItems` answer for it. Used by
`unread_fields_test.rs` and by `live_unread_field_tests.rs` in `copperpour-core`
([#1899](https://github.com/Copperpour/Copperpour/issues/1899)).

| Item | Data the vendored protocol lacks |
|---|---|
| Footprint R1 | custom property, and one each on a pad and a graphic |
| Footprint R2 | custom property, `fp_ellipse` |
| Track, line, text `NOTE`, text box `BOX` | custom property each |
| Zone on `B.Cu` | custom property; thieving with squares, size 1.25, gap 0.75, width 0.3 |

KiCad 11 also sends a border stroke for every text box and thieving settings for every
copper zone, whether or not anyone set them.

## The board

Two stock `R_0603_1608Metric` footprints, without 3D models, and the other items were
placed with KiCad 10.0.9's `pcbnew` Python module. The KiCad 11 elements were added to that
file, and KiCad 11.0.0-rc1 rewrote it:

```sh
kicad-cli pcb upgrade --force kicad11_only_fields.kicad_pcb
```

## The capture

KiCad 11.0.0-rc1, image `kicad/kicad:11.0.0-rc1`, with `kicad-cli api-server` holding a copy
of the board. The file is an encoded `kiapi.common.commands.GetItemsResponse` with the items
as KiCad sent them and no header. To write it again, with the copy open:

```sh
KICAD_API_SOCKET=<socket> COPPERPOUR_CAPTURE_IPC_FIXTURE=1 \
cargo test -p copperpour-ipc --test unread_fields_test -- --ignored kicad_11_keeps
```

The test edits the open copy but does not save it.
