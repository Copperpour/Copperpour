### New tool `import_design` (minor release)

Issue #1895. `import_design` in `project` turns `board_file`, `schematic_file` or both
from another EDA program (Eagle, Altium, PADS, CADSTAR, P-CAD and others; KiCad detects
the format) into a new KiCad project with `kicad-cli`:

```json
{ "board_file": "eagle/amp.brd", "schematic_file": "eagle/amp.sch",
  "output_dir": "kicad/amp" }
```

`output_dir` must not exist yet (its parent must) and names the project; a failed import
leaves nothing there. The result has `output_dir`, `project`, `schematic`, `boards`,
`files`, `notes`, and KiCad's `reports` (`board` and `schematic`: warnings, counts and
`layer_mapping`). KiCad 11 imports boards and schematics into one project; KiCad 10
imports a board only, without a project file or skipped items in its report
(`schematic_file` returns `unsupported_capability`). On KiCad 10, items on unmapped layers
stay on `UNDEFINED`, which `kicad-cli` refuses to load until resolved in the PCB Editor
and saved (`notes` counts them). Review with `run_erc` and `run_drc`.
