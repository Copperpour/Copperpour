# Issue 261: copper a flipped footprint's pads land on

`issue_261_flip.kicad_pcb` is the #96 repro board (`issue_96.kicad_pcb`) with three
changes made over IPC by Copperpour's tools in KiCad 10.0.9's PCB Editor, then saved by
the editor:

- R1 (pad 1 `NET_A`, pad 2 `NET_B`, at (110, 95)) turned to 45°, so pad 1 is at
  (109.417, 95.583) and pad 2 at (110.583, 94.417);
- a lone `NET_C` through via at (110.583, 95.583), 0.4 mm, 0.2 mm drill
  (`f7fcff47-8536-45fd-86b6-20b660e93772`);
- a lone `NET_C` track on B.Cu from (109.417, 94.417) to (107, 94.417), 0.25 mm
  (`d377a2d5-1962-45fa-966a-0b49866932db`).

Neither touches a pad of R1 on F.Cu. Flipped to B.Cu, R1 is mirrored top to bottom about
its anchor, so pad 1 lands on the track's end and pad 2 on the via, both on B.Cu.

The `issue_261_flip_*.ipc.bin` files are the live editor's answers with that board open:
the board as saved, then right after `flip_component` flipped R1 to B.Cu (KiCad's native
`FlipItems`), before anything was saved.

| File | Message | Request |
|------|---------|---------|
| `issue_261_flip_footprints.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_FOOTPRINT` |
| `issue_261_flip_tracks.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_TRACE` |
| `issue_261_flip_vias.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_VIA` |
| `issue_261_flip_arcs.ipc.bin` | `GetItemsResponse` (no items) | `GetItems` `KOT_PCB_ARC` |
| `issue_261_flip_enabled_layers.ipc.bin` | `BoardEnabledLayersResponse` | `GetBoardEnabledLayers` |
| `issue_261_flip_presence.ipc.bin` | `PadstackPresenceResponse` | `CheckPadstackPresenceOnLayers`: R1's pads and the three vias, on F.Cu and B.Cu |
| `issue_261_flip_polygons_before_F_Cu.ipc.bin` | `PadShapeAsPolygonResponse` | `GetPadShapeAsPolygon`: R1's pads on F.Cu |
| `issue_261_flip_footprints_after.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_FOOTPRINT`, after the flip |
| `issue_261_flip_vias_after.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_VIA`, after the flip |
| `issue_261_flip_tracks_after.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_TRACE`, after the flip |

## What they show

- After the flip, R1 is on B.Cu at the same anchor, its angle negated to -45° (its pads
  read back at 315°), with pad 1 at (109.417, 94.417) and pad 2 at (110.583, 95.583): a
  mirror top to bottom about the anchor's y.
- In the same commit KiCad gave the via R1 pad 2's net (`NET_B`) and the track pad 1's
  net (`NET_A`). Nothing reports it: the flip succeeds, and the two items simply carry
  other nets. The other copper keeps `NET_C`.
- Asked right after the flip, KiCad still answers as before it, byte for byte:
  `GetPadShapeAsPolygon` for R1's pads, on F.Cu and on B.Cu alike, gives
  `issue_261_flip_polygons_before_F_Cu.ipc.bin`, and `CheckPadstackPresenceOnLayers` gives
  `issue_261_flip_presence.ipc.bin` (both re-captured after the flip from this board and
  compared). So these files are also its answers after the flip; the outlines no longer
  cover the pads, and the footprint's own pad positions above are KiCad's word for where
  the pads went.

## Provenance

| | |
|---|---|
| KiCad | 10.0.9 (Linux x86_64), PCB Editor under Xvfb with the IPC API enabled |
| Board | `issue_96.kicad_pcb` edited with `rotate_component`, `add_via` and `route_trace`, saved by the editor |
| Flip | Copperpour's `flip_component`, driving KiCad's native `FlipItems` |
| Captured | 2026-12-16, with Copperpour's IPC client's read methods |

The item payloads and polygons are KiCad's own; the response envelopes were re-encoded by
the client (`GetItemsResponse` with `IRS_OK`; presence entries sorted by item and layer).
Nothing was saved after the flip, so the board file is the pre-flip board.

## Redaction

Nothing was removed. The messages hold the stock library's strings, the field names, the
four net names, protobuf type URLs and KIIDs. They hold no board path, username or
hostname.
