# Saved project connectivity

Copperpour placed stock `74xGxx:74LVC2G04` and `Device:R` symbols, added labels and
sheet pins and annotated the two uses of `cell.kicad_sch`. KiCad 10.0.8 saved each
schematic with `kicad-cli sch upgrade --force`. No PCB or footprints are needed.

From this directory, reproduce `before.xml` with:

```sh
kicad-cli sch export netlist --format kicadxml --output before.xml channels.kicad_sch
```

In a copy, replace `gate.kicad_sch` with `changed.kicad_sch` and repeat for `after.xml`.
Copperpour renamed the child's global label B to C before the second KiCad save.
The XML exports omit the machine-specific directory from the root source path.
`duplicate.kicad_sch` is the KiCad save of the cell before annotation. As a replacement
for `cell.kicad_sch` it assigns R1 to both instances.

| Net | Component pins in `before.xml` |
| --- | --- |
| `/A` | U1.6 on the root, R1.1 through Left's IN port |
| `B` | U1.1 on the root, U1.3 on Gate, R2.1 through Right's IN port |
| `/Gate/LONE` | U1.4 |
| `/Left/LOCAL` | R1.2 |
| `/Right/LOCAL` | R2.2 |

KiCad gives U1 a single `sheetpath` of `/` even though its second unit is on Gate.
In `after.xml`, U1.3 alone moves to C. Both cell instances use the same symbol UUID
but have distinct sheet paths and references.

`carried.xml` is a KiCad 10.0.9 export of the existing
`../region_cleanup_kicad10/carried-no-connect.kicad_sch` with the same format and
source path shortening. C1.2 has a no-connect flag. U1.1 and U1.2 are ordinary
open pins. KiCad names all three nets `unconnected-…` but marks only C1.2 with
`passive+no_connect`. The +5V power symbol is absent from the component list.
