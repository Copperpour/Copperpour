# Issue 1287: padstack presence right after a native flip

`issue_1287_flip.kicad_pcb` is a two-layer scratch board made with KiCad
10.0.8's own Python (`pcbnew`: stock `R_0402_1005Metric` as `R1` on F.Cu at
(100, 50), pads on nets PA and PB, and one 0.5 mm track from (140, 80) to
(160, 80) on each outer layer: TF on F.Cu
(`a5a6d53a-3069-437c-94e3-4554740803d0`) and TB on B.Cu
(`56b2a4b6-5afe-4ea4-8d0e-a34578a8df14`), directly under each other). The
board file is the saved, pre-flip board (`pcbnew.SaveBoard`); the captures
are the live editor's answers after `flip_component` flipped R1 to B.Cu
and before anything was saved.

| File | Message | Request |
|------|---------|---------|
| `issue_1287_footprints.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_FOOTPRINT` |
| `issue_1287_tracks.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_TRACE` |
| `issue_1287_vias.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_VIA` (none) |
| `issue_1287_arcs.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_ARC` (none) |
| `issue_1287_enabled_layers.ipc.bin` | `BoardEnabledLayersResponse` | `GetBoardEnabledLayers` |
| `issue_1287_presence.ipc.bin` | `PadstackPresenceResponse` | `CheckPadstackPresenceOnLayers`: both pads, on F.Cu and B.Cu |
| `issue_1287_polygons_before_F_Cu.ipc.bin` | `PadShapeAsPolygonResponse` | `GetPadShapeAsPolygon`: both pads on F.Cu, as placed |
| `issue_1287_polygons_before_B_Cu.ipc.bin` | `PadShapeAsPolygonResponse` | `GetPadShapeAsPolygon`: both pads on B.Cu, as placed |

## What they show

- The footprint is on B.Cu (`FootprintInstance.layer`, rotation -0.0), and
  each pad's padstack lists B.Cu, B.Mask and B.Paste.
- Presence disagrees: both pads are `PSP_PRESENT` on F.Cu and
  `PSP_NOT_PRESENT` on B.Cu. Until the board is saved and reloaded, a
  check that trusts presence alone tests the flipped pads on F.Cu (#1287).
- Each padstack's single normal copper entry is keyed to F.Cu, the
  all-layers sentinel, before and after the flip alike.

## Tests

| Test | Asserts |
|---|---|
| `a_move_right_after_a_flip_checks_the_new_layer` | served `move_component` dry run to (150, 80) reports coverage layers `["B.Cu"]` and both pads conflicting with the TB track on B.Cu, and sends only reads |
| `non_stale_not_present_excludes_listed_pad_layer` | served dry run with non-stale `PSP_NOT_PRESENT` on every layer excludes the listed B.Cu pads (`layers: []`, `pad_count: 0`, no conflicts) |
| `non_stale_missing_or_unknown_presence_skips_unlisted_layer` | served dry run with F.Cu omitted for pad 1 and `PSP_UNKNOWN` for pad 2 (B.Cu present) skips unlisted F.Cu and reports only B.Cu / TB conflicts |
| `empty_padstack_layers_falls_back_to_presence` | served dry run with padstacks stripped falls back to presence alone and reports F.Cu / TF conflicts |

## Provenance

| | |
|---|---|
| KiCad | 10.0.8 (Linux x86_64), PCB Editor headless under Weston, IPC enabled |
| Board | built with `pcbnew` Python and saved with `PCB_IO_KICAD_SEXPR` |
| Flip | Copperpour's `flip_component`, driving KiCad's native `FlipItems` |
| Captured | 2026-12-11, with Copperpour's IPC client's read methods |

The item payloads are KiCad's own `Any` bytes; the response envelopes were
re-encoded by the client (`IRS_OK` status; presence entries sorted by pad
and layer). Nothing was saved in the editor, so the board file on disk
stayed the pre-flip board throughout.
