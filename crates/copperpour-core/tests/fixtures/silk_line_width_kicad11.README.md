# The silkscreen line width settings in a KiCad 11 project

`silk_line_width_kicad11.kicad_pro` is a project file KiCad 11 migrated from KiCad 10's
format and saved. It holds the silkscreen text thickness settings under KiCad 11's names
(#1553).

## Provenance

1. `netclass_diff_pair_kicad10.kicad_pro` and its board, saved by KiCad 10.0.6, were
   copied under the new name. Two values were changed from KiCad's defaults, so that the
   migrated ones can be told from them: `min_text_thickness` from 0.08 to 0.11 and the
   `text_thickness` severity from `warning` to `error`.
2. `kicad-cli api-server` of the `kicad/kicad:11.0.0-rc1` Docker image (Linux) opened the
   board, and the API's `SaveDocument` saved it with its project.

The committed file is that output; nothing in it was edited by hand.

SHA-256: `4dbd4226d5909b9b6b683ef45d9758e5cd274968878cc2b972973ba902cb9ef8`

## What it shows

| In `board.design_settings` | KiCad 10 file | This file |
|---|---|---|
| `meta.version` | 2 | 4 |
| Minimum in `rules` | `min_text_thickness`: 0.11 | `min_silk_line_width`: 0.11 |
| Severity in `rule_severities` | `text_thickness`: `error` | `line_width`: `error` |

The old keys are gone (`BOARD_DESIGN_SETTINGS::migrateSchema3to4`,
`pcbnew/board_design_settings.cpp`).
