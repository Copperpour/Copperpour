# Sheet pin bus fixture

Two child sheets whose `D[0..1]` sheet pins are joined on the parent by a bus
alone, with no label on the parent. It backs the layout comparison's check of
which sheet pins a bus joins.

## Provenance

Drawn with Copperpour 0.19.0 tool calls (`create_project`,
`add_hierarchical_sheet`, `add_schematic_component` with KiCad 10's stock
`Device:R`, `add_bus`, `add_bus_entry`, `add_wire`, `add_schematic_net_label`,
`add_no_connect`, `import_sheet_pins`, `batch_add_bus`), then resaved with
`kicad-cli sch upgrade --force` (KiCad 10.0.8) on each `.kicad_sch`, so every
sheet carries `(generator "eeschema")` and `(version 20260306)`. Nothing was
edited by hand. A second `upgrade --force` changes no byte. The project file
is not needed and is not committed.

## The sheets

| File | Contents |
|---|---|
| `sheet_pin_bus.kicad_sch` | Sheet `A` (`fbe2be96-fb54-4689-8130-f9db533289b1`, file `a.kicad_sch`) with pin `D[0..1]` at (81.28, 53.34); sheet `B` (`88802a0b-7549-4e90-a744-48dee2963887`, file `b.kicad_sch`) with pin `D[0..1]` at (127, 53.34); a bus between them in three segments: `dae5f951-6e61-4162-a719-2784fb219bca` from (81.28, 53.34) to (91.44, 53.34), `41dfe442-7646-44e1-8d75-138074a52cab` on to (116.84, 53.34) and `ad99c815-8eb8-4f9d-a5dd-6e9d963bfa11` on to (127, 53.34). |
| `a.kicad_sch` | `R1`; a bus with the hierarchical label `D[0..1]`, a bus entry and a wire labelled `D0` to `R1` pin 1; a no-connect on pin 2. |
| `b.kicad_sch` | The same with `R2`. |

## KiCad's answer (kicad-cli 10.0.8)

`kicad-cli sch export netlist --format kicadxml sheet_pin_bus.kicad_sch`:

| Sheet | Net with `R1` pin 1 | Net with `R2` pin 1 |
|---|---|---|
| As committed | `/A/D0` (`R1.1`, `R2.1`) | the same net |
| Middle bus segment deleted with `batch_delete`, nothing else changed | `/A/D0` (`R1.1`) | `/B/D0` (`R2.1`) |
| Local labels `D[0..1]` added on the bus at (86.36, 53.34) and (121.92, 53.34) with `add_schematic_net_label` | `/D0` (`R1.1`, `R2.1`) | the same net |
| The same labels, and the middle segment deleted | `/D0` (`R1.1`, `R2.1`) | the same net |

The bus is the only connection between the two `D0` members, so deleting its
middle segment splits the net. Two labels with the same name on the bus join
its pieces again by name.

## A middle sheet

The tests also add a hierarchical label to this sheet's bus, which makes it
stand for a middle sheet: one whose hierarchical label reaches a child sheet
pin only through the bus. A project drawn with the same tools (not committed:
it was not resaved by KiCad) checks that case with kicad-cli 10.0.8. Its root
places sheet `M` (`middle.kicad_sch`) and sheet `B`, joined by a bus between
`M`'s pin `UP[0..1]` and `B`'s pin `D[0..1]`. In `middle.kicad_sch`, the
hierarchical label `UP[0..1]` is joined by a bus of three segments to the pin
`D[0..1]` of sheet `A`. `A` and `B` are the child sheets above.

| Sheet | Nets |
|---|---|
| As drawn | `/B/D0` (`R1.1`, `R2.1`) |
| Middle segment of the bus in `middle.kicad_sch` deleted | `/M/A/D0` (`R1.1`) and `/B/D0` (`R2.1`) |
| Bus whole; the label `UP[0..1]` moved one grid step off its end with `move_schematic_label` | `/M/A/D0` (`R1.1`) and `/B/D0` (`R2.1`) |

KiCad maps the members of `UP[0..1]` to those of `D[0..1]` by position, so
the bus joins them although the names differ, and a cut, or the label leaving
the bus, splits the net.
