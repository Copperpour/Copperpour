# Duplicate sheet-pin fixture

`duplicate_pins.kicad_sch` is the `sheet_pin_edges.kicad_sch` parent with a
second passive pin named A on the sheet's left edge at (101.6, 111.76, 180),
listed after B as a newly added pin is, and a five-segment wire that runs
outside the sheet from the first A at (101.6, 106.68) to B at
(152.4, 106.68). The pin and wire records were added to an LF copy named
`sheet_pin_edges.kicad_sch`, next to `child.kicad_sch` and an empty
`sheet_pin_edges.kicad_pro`, so the instance keeps the project name
`sheet_pin_edges`. KiCad 10.0.8 resaved it (`kicad-cli sch upgrade --force`),
keeping both A pins and sorting the wires by UUID; a second resave is
byte-identical. The copy was then renamed.

Both A pins reach the child's label A. KiCad 10.0.8
(`kicad-cli sch export netlist --format kicadxml`) puts R1.1 and R2.1 on one
net through the wire, and splits them once the segment
`a2c85624-7f51-4ceb-b06b-99adfd0a5930` at the first A is removed:

```text
fixture:          /child/A: R1.1, R2.1
segment removed:  /child/A: R1.1
                  /child/B: R2.1
```
