# `footprint_locked_rule_area_kicad10.kicad_pcb`

The `zone_stitching_footprint_keepout_kicad10` board (see its README) with the rule area
that footprint MK1 owns locked. `footprint_groups_tests.rs` uses it to require that the
check the live footprint edits run names MK1, as KiCad's API update unlocks the zone, and
`pcb_sync/tests/footprints.rs` that `update_pcb_from_schematic` refuses to update it.

## What is on it

Everything on `zone_stitching_footprint_keepout_kicad10.kicad_pcb`, byte for byte, and one
line more: pcbnew wrote `(locked yes)` as the first child of MK1's `(zone …)`, before its
`(layers "F.Cu" "B.Cu")`.

## Provenance

| | |
|---|---|
| KiCad | 10.0.8 (`kicad-cli version`: `10.0.8`; `pcbnew.GetBuildVersion()`: `10.0.8-10.0.8~ubuntu24.04.1`), pcbnew Python on Linux |
| Script | `footprint_locked_rule_area_kicad10.generate.py`: `LoadBoard` of `zone_stitching_footprint_keepout_kicad10.kicad_pcb`, `FindFootprintByReference("MK1")`, `SetLocked(True)` on its one zone, a rule area, `SaveBoard` into a scratch directory, then copies only the `.kicad_pcb` here |

| File | SHA-256 (first 16) | Bytes |
|---|---|---|
| `footprint_locked_rule_area_kicad10.kicad_pcb` | `d62b2b05933c128a` | 29721 |

A rerun writes the same bytes: the script adds no item, so pcbnew draws no new UUID.
