# Series path

A signal that crosses two sheets through series parts, and every way its path can end.
Copperpour 0.22.0 placed KiCad's stock `Device`, `Connector`, `Connector_Generic`,
`74xGxx` and `power` symbols, labels, wires and sheet pins, and marked R4 Do Not Populate
and R6 excluded from the board. KiCad 10.0.8 then saved both sheets with `kicad-cli sch
upgrade --force`; a second save is byte-identical. No PCB or footprints are needed.

From this directory, reproduce `series_path.xml` with:

```sh
kicad-cli sch export netlist --format kicadxml -o series_path.xml series_path.kicad_sch
```

The committed export omits its date and the directory of the root source path. KiCad
11.0.0-rc1 exports the same nets, pins and marks.

| From `/IN` | Leads to | Why it is there |
| --- | --- | --- |
| R1 and C1, in parallel | `/MID`, and the child's MID port | the second closes a loop |
| R2 | `SYS` | a `+3V3` power symbol that a global label outranks |
| R8 | `/VRAW`, and TP5 on the child | a `PWR_FLAG` on a local label |
| FB1, on the child | `/Filter/FILTERED` | the second part in series |

| From `/Filter/FILTERED` | Leads to | Why it is there |
| --- | --- | --- |
| C2 | `GND` | a power symbol |
| R3 | `/Filter/VIO` | U1's power input and no power symbol |
| R4, Do Not Populate | `/Filter/TEST` | not fitted |
| R6, off the board | `/Filter/SPARE` | not fitted |
| R7 | `+5V/A` | a `+5V` symbol and a global label on the parent's sheet pin, beside no part; the label is saved as `+5V{slash}A` |
| R9 | nothing | an open pin |
| RN1, eight pins | `/Filter/PACK` | not a two-pin part |
| U1.1 | | the far end |

| From `/Filter/DRIVE`, U1's output | Leads to | Why it is there |
| --- | --- | --- |
| R5 | `OUT` | a global label with no power symbol |
| R50 and C3, in series | `OUT` | a loop with R5; only the two are on `/Filter/LEAD` between them |
| RT1 | `VRAW` | a global net beside the root's local `/VRAW` |

`SYS`, `/VRAW` and `+5V/A` have passive pins alone, and KiCad leaves power symbols out of
its export, so the export does not show that they are supplies. KiCad's ERC says of the
first: "Both SYS and +3V3 are attached to the same items; SYS will be used in the
netlist".
