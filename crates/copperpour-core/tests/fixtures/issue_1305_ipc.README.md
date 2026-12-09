# Issue 1305 live KiCad IPC captures

Two protobuf payloads from KiCad 10.0.8 (10.0.8-10.0.8~ubuntu24.04.1, Linux),
captured on 2026-12-08 from a running PCB editor. They record what KiCad lists
as connected to a pad under a filled copper zone.

## Board

A three-resistor project (`Resistor_SMD:R_0805_2012Metric`, R1–R3, pin 1 of
each on `/GND`). KiCad's `pcbnew` Python API placed the footprints and added,
all on `/GND`:

- an F.Cu track from R1 pad 1's centre to a through via, and an F.Cu track
  from the via to R3 pad 1;
- an F.Cu track from R2 pad 1 to a dangling end inside the zone;
- an F.Cu zone over all three, filled with `ZONE_FILLER` before the board was
  saved and opened in the editor.

R2's track therefore reaches R1 pad 1 only through the zone's fill.

## Files

- `issue_1305_r1.ipc.bin`: `R1`, a `kiapi.board.types.FootprintInstance` as
  `GetItems` (`KotPcbFootprint`) returned it. Its pads carry absolute board
  positions.
- `issue_1305_r1_pad_1_connected.ipc.bin`: a
  `kiapi.common.commands.GetItemsResponse`, KiCad's reply to
  `GetConnectedItems` for R1 pad 1 with types `KotPcbTrace`, `KotPcbArc`,
  `KotPcbVia` and `KotPcbZone`. It lists the zone, both R1 tracks, the via and
  R2's track. With the zone unfilled, KiCad's reply listed neither the zone
  nor R2's track.

## How they were made

The replies were read with kicad-python 0.9.3, which decoded them to protobuf
JSON (field names as in the `.proto` files, `Any` type URLs kept). Each was
parsed back with the protobuf library's `json_format.ParseDict` against the
descriptors of `crates/copperpour-ipc/proto` and serialised. Decoding each file
again gives JSON equal to KiCad's decoded reply. No value was edited. The files
are KiCad's replies re-encoded from that JSON, not its wire bytes: a field
kicad-python 0.9.3's protos do not define would not survive. Every field the
test reads (positions, layers, pad-stack layers, via drill span, KIIDs) did.
The messages hold only KIIDs, stock library strings, net names and the
schematic's file name.
