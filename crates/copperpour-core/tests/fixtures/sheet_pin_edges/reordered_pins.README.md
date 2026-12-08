# Reordered sheet-pin fixture

`reordered_pins.kicad_sch` reproduces the parent sheet left by deleting port
A and re-importing it with its original type and position: B is listed before
A, and A has a new UUID. To make it, the two pin records of
`sheet_pin_edges.kicad_sch` were swapped and A's UUID replaced in an LF copy
with the same file name, next to `child.kicad_sch` and an empty
`sheet_pin_edges.kicad_pro`, so the instance keeps the project name
`sheet_pin_edges`. KiCad 10.0.8 resaved it (`kicad-cli sch upgrade --force`)
byte-identically, keeping B before A, and the copy was then renamed.

KiCad 10.0.8 exports the same memberships for both parents
(`kicad-cli sch export netlist --format kicadxml`):

```text
/child/A: R1.1
/child/B: R2.1
```
