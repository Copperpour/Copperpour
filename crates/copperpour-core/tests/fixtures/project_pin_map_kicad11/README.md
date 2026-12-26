# KiCad 11 pin-to-pad maps

Copperpour placed stock `Device:R` (R1–R5) and `Amplifier_Operational:LM358` (U1, all
three units) symbols and put one label on each pin, named `<reference>_P<pin>`. KiCad
10.0.9 saved it with `kicad-cli sch upgrade --force`. Copperpour has no tool that writes
pin maps, so they were added by hand to that save. `Device:R` got `associated_footprints`
(`Resistor_SMD:R_0402_1005Metric` → `swap`) and the maps `swap` (1→2, 2→1) and `far`
(1→3, 2→4). `LM358` got the map `alt` (1→7, 7→1). The placed symbols got the overrides
in the table. KiCad 11.0.0-rc1 (`kicad/kicad:11.0.0-rc1`) then saved
`pin_map.kicad_sch` with `kicad-cli sch upgrade --force` and exported `pin_map.xml`:

```sh
kicad-cli sch export netlist --format kicadxml --output pin_map.xml pin_map.kicad_sch
```

The machine-specific directory was removed from the root source path in all exports.

| Symbol | Footprint | `pin_map_override` | Pads of pins 1, 2 (U1: 1, 7) in `pin_map.xml` |
| --- | --- | --- | --- |
| R1 | R_0402 | `named_map` `far` | 3, 4 |
| R2 | R_0402 | none (library default) | 2, 1 |
| R3 | R_0603 | none, no associated map | 1, 2 |
| R4 | R_0402 | `identity`, edit 1→9 | 1, 2 (identity ignores edits) |
| R5 | R_0402 | `library_default`, edit 2→7 | 2, 7 |
| U1 unit 1 | none | `named_map` `alt` | 7 |
| U1 unit 2 | none | `delegate` | 1 (follows unit 1) |
| U1 unit 3 | none | none | 8 and 4 unchanged |

U1's pins 2, 3, 5 and 6 keep their numbers. Every net has one node, so each label names
the symbol pin that KiCad's pad stands for.

`shared_pad.xml` is the same export after two edits to `pin_map.kicad_sch`, which the
tests repeat: `far`'s `(entry "2" "4")` became `(entry "2" "3")`, and label `R1_P2`
became `R1_P1`. RC1's resave of the edited file is byte-identical. Both R1 pins are then
on pad 3 of one net, and KiCad writes the node `R1.3` twice, once per symbol pin.

`shared_pad.net` is RC1's board-oriented export of the same edited file, which repeats
the node as well:

```sh
kicad-cli sch export netlist --format kicadsexpr --output shared_pad.net pin_map.kicad_sch
```

With the first edit alone, the pins stay on two nets. RC1's export then differs from
`pin_map.xml` only in R1's second node, `pin="3"` instead of `pin="4"`, so `R1.3` is on
both nets. ERC reports `pin_map_duplicate_pad` in both cases.
