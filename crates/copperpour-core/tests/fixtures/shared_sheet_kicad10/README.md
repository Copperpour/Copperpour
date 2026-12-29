# Two projects that share a sheet

`alpha` and `beta` are in one folder, and both place `shared.kicad_sch` (#2021).

## Provenance

Built through Copperpour with `create_project`, `add_schematic_component`,
`add_power_symbol` and `add_hierarchical_sheet` from KiCad 10.0.9's stock `Device:R`,
`power:GND` and `power:+3V3`. R1, R2 and a GND symbol were placed on the shared sheet
while only `alpha` placed it. `add_hierarchical_sheet` then added `beta`'s records. Each
schematic was force-resaved by KiCad 10.0.9:

```text
kicad-cli sch upgrade --force <file>.kicad_sch
```

The `.kicad_pro` files are those `create_project` wrote.

## Contents

| File | `alpha` | `beta` |
|---|---|---|
| `alpha.kicad_sch` | R5, #PWR01 | |
| `beta.kicad_sch` | | R9, #PWR01, #PWR03 |
| `shared.kicad_sch` | R1, R2, #PWR02 | R1, R2, #PWR02 |

The next free power number is #PWR03 in `alpha` and #PWR04 in `beta`.

## Oracle

`kicad-cli sch export netlist` on each root lists these components:

| Root | As committed | After `add_schematic_component` places R3 on the shared sheet |
|---|---|---|
| `alpha.kicad_sch` | R1, R2, R5 | R1, R2, R3, R5 |
| `beta.kicad_sch` | R1, R2, R9 | R1, R2, R3, R9 |
