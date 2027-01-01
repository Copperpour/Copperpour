# `post_machined_via_kicad11.kicad_pcb` and `post_machined_via_kicad11.ipc.bin`

A board with KiCad 11 post-machined vias and a post-machined footprint pad, and KiCad
11's `GetItems` answer for it. Used by `unread_fields_test.rs`, by
`live_unread_field_tests.rs` in `copperpour-core` and by `board_mock.rs` in
`copperpour-tools-pcb`
([#2077](https://github.com/Copperpour/Copperpour/issues/2077)).

| Item | Position | Post-machining |
|---|---|---|
| Footprint `J1` pad `1` | `(95, 100)` | front counterbore, size 2.0 mm, depth 0.4 mm |
| Via 1 (`89bafc26-...`) | `(105, 100)` | front counterbore, size 1.6 mm, depth 0.5 mm |
| Via 2 (`76b04139-...`) | `(110, 100)` | back countersink, 1.8 mm, depth 0.6 mm, 90° |
| Via 3 (`4db91ab4-...`) | `(115, 100)` | none (plain through via) |

## The board

One stock `Connector_PinHeader_2.54mm:PinHeader_1x02_P2.54mm_Vertical` footprint
(`J1`, without 3D models), a board outline, and three through vias on net `GND` were
placed with KiCad 10.0.9's `pcbnew` Python module. The `(front_post_machining ...)`
and `(back_post_machining ...)` blocks were added to that file, and KiCad 11.0.0-rc1
rewrote it:

```sh
kicad-cli pcb upgrade --force post_machined_via_kicad11.kicad_pcb
```

## The capture

KiCad 11.0.0-rc1, image `kicad/kicad:11.0.0-rc1`, with `kicad-cli api-server` holding
a copy of the board. The file is an encoded `kiapi.common.commands.GetItemsResponse`
with the vias and footprint as KiCad sent them and no header. To write it again, with
the copy open:

```sh
KICAD_API_SOCKET=<socket> COPPERPOUR_CAPTURE_IPC_FIXTURE=1 \
cargo test -p copperpour-ipc --test integration -- --ignored kicad_11_keeps_post_machining
```

The test moves the post-machined vias and `J1` in the open copy, copies both vias, and
deletes them and puts them back. It checks that KiCad's board text has the same
post-machining blocks for each. It does not save the board.
