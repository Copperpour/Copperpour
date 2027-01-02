# Blank part-number fixture

`blank_part_numbers_kicad10.kicad_sch` gives `check_bom_health` three `U` parts whose
`MPN` and `LCSC` fields exist but are blank in different combinations (#2065).

## Provenance

Built through Copperpour with `create_project` (project `blank_part_numbers`) and three
`add_schematic_component` calls for KiCad 10.0.9's stock `Timer:NE555D`, each with
footprint `Package_SO:SOIC-8_3.9x4.9mm_P1.27mm` and the `fields` below. The sheet was
then force-resaved by KiCad 10.0.9 beside its project, and renamed:

```text
kicad-cli sch upgrade --force blank_part_numbers.kicad_sch
```

What is committed is that Eeschema serialization: `(generator "eeschema")`,
`(version 20260306)`, `(generator_version "10.0")`. The project file is not. The part
numbers are placeholders built from the PR number; they don't identify a part.

## Cases

| Part | `MPN` | `LCSC` | Counts as missing |
|---|---|---|---|
| `U1` | empty | three spaces | yes |
| `U2` | empty | `C2069002` | no: `LCSC` has a value |
| `U3` | `MPN-2069-U3` | empty | no: `MPN` has a value |

## KiCad's own answer

KiCad keeps blank fields on save, and keeps the spaces:

```text
kicad-cli sch export bom --fields Reference,MPN,LCSC --output bom.csv \
  blank_part_numbers_kicad10.kicad_sch
```

```text
"Reference","MPN","LCSC"
"U1","","   "
"U2","","C2069002"
"U3","MPN-2069-U3",""
```

`kicad-cli sch erc --severity-all` finds 42 violations, all from parts placed with
nothing wired: 24 `pin_not_connected`, 12 `pin_not_driven` and 6
`power_pin_not_driven`.
