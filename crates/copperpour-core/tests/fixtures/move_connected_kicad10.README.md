# Connected move fixture

`move_connected_kicad10.kicad_sch` holds twelve small circuits, one for each way a
symbol's connections follow it when `move_connected` moves it, or for a move it must
refuse. `move_connected_child_kicad10.kicad_sch` is the child of its one hierarchical
sheet, holding only the `SP` hierarchical label that its sheet pin names.

## Provenance

Built through Copperpour against KiCad's stock `Device`, `power` and
`Connector_Generic` libraries: `create_schematic`, `add_schematic_component`,
`add_wire` (which inserted the four junctions), `add_schematic_net_label`,
`add_power_symbol`, `add_no_connect`, `add_bus`, `add_bus_entry`,
`add_hierarchical_sheet` and `add_sheet_pin`, beside a project from `create_project`.
The project's files were then removed, and both sheets parsed and force-resaved by
KiCad 10.0.8 on Ubuntu 24.04:

```text
kicad-cli sch upgrade --force move_connected_kicad10.kicad_sch
kicad-cli sch upgrade --force move_connected_child_kicad10.kicad_sch
```

What is committed is that Eeschema serialization. Three `netclass_flag` directive
labels were typed in by hand before the last resave, because Copperpour has no tool for
them: UUID `6b1f2a3c-…3a4b` at `(105.41, 44.45)`, UUID `7c2a3b4d-…4b5c` at
`(190.5, 41.91)` and UUID `8d3b4c5e-…5c6d` at `(58.42, 152.4)`, each with a `Netclass`
field `Signal`. KiCad kept them, added `(show_name no)` and `(do_not_autoplace no)` to
the fields, and changed nothing else of them. A second resave is byte-identical.

## Layout

Every `R` is a `Device:R` at rotation 0, so pin 1 is 3.81 above its origin and pin 2 is
3.81 below; `R16` alone is at rotation 90, with pin 2 to the right.

| Circuit | Items | What it is for |
|---|---|---|
| A | `R1` at `(50.8, 50.8)`; wire `900efb54` up from pin 1 to `(50.8, 38.1)` with label `SIG` at `(50.8, 40.64)` on it, wire `1be36b73` on to `R2` pin 1; wire `89964a91` from pin 2 across to `R3` pin 1, drawn towards `R3`; `R17` at `(76.2, 58.42)`, with pin 1 on that wire's line beyond `R3` | a wire along a move and a wire across it; a label, and a pin, that a sliding wire must not leave or run over |
| B | `R4` at `(101.6, 50.8)`; three wires from pin 1 meeting at the junction `(101.6, 44.45)`, global label `STUB` at `(101.6, 41.91)`, hierarchical label `HB` at `(101.6, 43.18)`, label `TAP` at `(109.22, 44.45)`, directive label at `(105.41, 44.45)`; no-connect `faee681f` on pin 2; `R5` at `(127, 50.8)` with a `STUB` global label on pin 1 | a wire island that reaches no pin but `R4`'s; `R5` shares its net by name only |
| C | `R6` at `(50.8, 101.6)` with `#PWR01` (+3V3) and `R16` pin 2 on pin 1 and `#PWR02` (GND) on pin 2, no wire | pins that touch; two of them stay at one point |
| D | `R7` at `(101.6, 101.6)`; pin 2 on the junction `(101.6, 105.41)` where wire `6f792504` from `R8` pin 1 meets wire `61ac3332` to `R9` pin 1 | a contact that two wire ends share |
| E | `R10` at `(152.4, 50.8)`; `#PWR03` (+5V) and the end of wire `fa368d4d` to `R11` pin 1 both on pin 1, with a junction | a wire end on a pin that stays |
| F | `R12` at `(152.4, 101.6)`; diagonal wire `cb7339e5` from pin 1 to `R13` pin 2 at `(157.48, 92.71)` | a wire with no axis to follow |
| G | `R14` at `(190.5, 50.8)`; wire `d318ca99` up from pin 1 to `(190.5, 38.1)` with the directive label at `(190.5, 41.91)` on it, wire `365006ea` on to `R15` pin 1 | a wire that must keep reaching its directive label |
| H | `J1` (`Conn_01x04`) at `(63.5, 147.32)`, pins at x 58.42; wire `5ddd923b` from pin 1 to pin 2; wire `e16db81f` from pin 2 to `R18` pin 1, with the junction `(58.42, 147.32)`; wire `5fbfbd25` from pin 3 to `(53.34, 149.86)`, where no-connect `cc64d901` sits on no pin; the directive label `8d3b4c5e` on pin 4, which has no wire | a wire between two moved pins; a no-connect at the end of a stub; a directive label on a bare pin |
| I | `RN1` (`R_Pack02_Split`), unit 1 at `(101.6, 147.32)` and unit 2 at `(127, 147.32)`; wire `7714e64a` up from pin 4 to `(101.6, 138.43)`, wire `d6219054` on to `R19` pin 1; wire `7a36e647` down from pin 2 to label `RNB` at `(127, 156.21)` | a symbol of two units |
| J | sheet `19819ab9` at `(165.1, 137.16)`, 25.4 x 15.24, with sheet pin `SP` at `(165.1, 142.24)`; wire `6c086908` from `R20` pin 1 to the sheet pin | a wire that ends on a sheet pin |
| K | bus `5fb38ab7` `(180.34, 160.02)-(180.34, 177.8)` with label `D[0..3]`, bus entry `504351b9` at `(177.8, 165.1)`; wire `e402196f` from `R21` pin 1 to the bus entry, with label `D0` | a wire that ends on a bus entry |
| L | wires `f929bfdb` `(190.5, 101.6)-(203.2, 101.6)` and `3fda9bde` `(195.58, 101.6)-(208.28, 101.6)`, on no pin | two wires that lie along each other before any move, which no move is refused for |

## Oracle

`kicad-cli sch export netlist` on the fixture:

| Net | Pins |
|---|---|
| `+3V3` | R6.1, R16.2 |
| `+5V` | R10.1, R11.1 |
| `GND` | R6.2 |
| `/SIG` | R1.1, R2.1 |
| `/RNB` | RN1.2 |
| `/D0` | R21.1 |
| `/Child/SP` | R20.1 |
| `Net-(R1-Pad2)` | R1.2, R3.1 |
| `Net-(R7-Pad2)` | R7.2, R8.1, R9.1 |
| `Net-(R12-Pad1)` | R12.1, R13.2 |
| `Net-(R14-Pad1)` | R14.1, R15.1 |
| `Net-(J1-Pin_1)` | J1.1, J1.2, R18.1 |
| `Net-(RN1A-R1.2)` | RN1.4, R19.1 |
| `STUB` | R4.1, R5.1 |

The twenty-four other pins are each alone on an `unconnected-(…)` net: pin 2 of `R2`,
`R3`, `R4`, `R5`, `R8` to `R12`, `R14`, `R15` and `R17` to `R21`, pin 1 of `R7`, `R13`,
`R16` and `R17`, `J1` pins 3 and 4 and `RN1` pins 1 and 3.

`kicad-cli sch erc --severity-all` reports `pin_not_connected` (twenty-two of those
pins, as `R4` pin 2 and `J1` pin 3 have their no-connects, and the `HB` label),
`power_pin_not_driven` (the three power symbols), `multiple_net_names` (`STUB` and
`TAP`), `isolated_pin_label` (`RNB` and `D0`), `label_dangling` (`SP` in the child),
`unconnected_wire_endpoint` (four) and `wire_dangling` (two) for circuit L,
`undefined_netclass` (`Signal`, three times, as there is no project file) and
`lib_symbol_issues` (no library table). All are deliberate.

Each move marked "same" was written by `move_connected` and read back by `kicad-cli`:
the netlist's `(nets …)` pins, net by net, and the ERC violations by kind and count are
both as on the fixture. A refused move wrote nothing.

| Move | KiCad's answer | Expected |
|---|---|---|
| `R1` to `(50.8, 48.26)` | same | wire `900efb54` ends at `(50.8, 44.45)`; a new wire `(50.8, 54.61)-(50.8, 52.07)`; wire `89964a91` untouched |
| `R3` to `(66.04, 58.42)` | same | wire `89964a91` ends at `(66.04, 54.61)`; no new wire |
| `R4` to `(104.14, 53.34)` | same | its three wires, the junction, `STUB`, `HB`, `TAP`, the directive label with its field and the no-connect all move by `(2.54, 2.54)` |
| `R6` to `(58.42, 101.6)` | same | the power symbols and `R16` stay; new wires `(50.8, 97.79)-(58.42, 97.79)`, with a junction at its first point, and `(50.8, 105.41)-(58.42, 105.41)` |
| `R7` to `(104.14, 99.06)` | same | both rail wires and the junction stay; a new wire `(101.6, 105.41)-(101.6, 102.87)-(104.14, 102.87)`, as the other elbow would lie on wire `61ac3332` |
| `R10` to `(149.86, 50.8)` | same | wire `fa368d4d` and `#PWR03` stay; a new wire `(152.4, 46.99)-(149.86, 46.99)` |
| `R12` to `(154.94, 101.6)` | same | the diagonal wire stays; a new wire `(152.4, 97.79)-(154.94, 97.79)` |
| `J1` to `(66.04, 147.32)` | same | wires `5ddd923b` and `5fbfbd25`, the junction, the no-connect `cc64d901` and the directive label on pin 4 move by `(2.54, 0)`; wire `e16db81f` ends at `(60.96, 147.32)` |
| `RN1` to `(104.14, 149.86)` | same | both units move by `(2.54, 2.54)`; wire `7714e64a` ends at `(101.6, 146.05)`, with a new wire on to `(104.14, 146.05)`; wire `7a36e647` and `RNB` move with unit 2 |
| `R20` to `(152.4, 151.13)` | same | wire `6c086908` stays on the sheet pin; a new wire `(152.4, 142.24)-(152.4, 147.32)` |
| `R21` to `(165.1, 173.99)` | same | wire `e402196f` and `D0` stay on the bus entry; a new wire `(165.1, 165.1)-(165.1, 170.18)` |
| all eleven, one after another | same | — |
| `R4` to `(119.38, 60.96)` | `STUB` becomes R4.1, R5.1, R5.2 | refused: the island's wire end lands on `R5` pin 2 |
| `R2` to `(58.42, 50.8)` | `Net-(R1-Pad2)` gains R2.2 | refused: pin 2 lands on wire `89964a91` and would join its net |
| `R1` to `(50.8, 41.91)` | — | refused: wire `900efb54` would be left with no length |
| `R1` to `(50.8, 43.18)` | `/SIG` becomes `Net-(R1-Pad1)`; one more `label_dangling` | refused: wire `900efb54` would end at `(50.8, 39.37)`, short of `SIG` |
| `R14` to `(190.5, 44.45)` | same nets; one more `label_dangling` | refused: wire `d318ca99` would end at `(190.5, 40.64)`, short of its directive label |
| `R3` to `(81.28, 58.42)` | same nets, same ERC | refused: wire `89964a91` would run through the end of `R17` pin 1, with no dot |
| `R8` to `(104.14, 109.22)` | — | refused: wire `6f792504` would lie along wire `61ac3332` |
| `R7` to `(104.14, 101.6)` | — | refused: the new wire `(101.6, 105.41)-(104.14, 105.41)` would lie on wire `61ac3332` |

KiCad's answers for the five refused moves that have one were taken from files written
with the tool's two comparisons disabled; the shipped tool refuses them and writes
nothing.
