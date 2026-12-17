# Horizontal power leads

Three GND symbols, each at the end of a long horizontal lead into the left-facing pin of
a `Conn_01x01`, for the cleanup preview's power stub on a horizontal pin. Cleanup
shortens each lead to a 2.54 mm stub ending at `(53.34, y)` and tries the GND symbol in
its library direction (body down) first.

| Lead | Connector pin | GND symbol | What the library direction meets |
| --- | --- | --- | --- |
| `#PWR01` | J1.1 at `(55.88, 50.8)` | `(40.64, 50.8)` | Nothing. |
| `#PWR02` | J2.1 at `(55.88, 76.2)` | `(40.64, 76.2)` | `R1` at `(53.34, 83.82)`: its pin 1 at `(53.34, 80.01)` points up at the stub end. |
| `#PWR03` | J3.1 at `(55.88, 101.6)` | `(40.64, 101.6)` | Its own Value text, moved to `(43.18, 101.6)` on the lead, so 2.54 mm right of the symbol, which is where the new stub runs. |

## Provenance

Drawn by tool calls on `main` at `5526c80c`, against KiCad 10.0.8's stock
`Connector_Generic`, `Device` and `power` libraries: `create_project`
(`horizontal-power.kicad_pro` is the project file it wrote; the symbol instances name
that project), then for each lead `add_schematic_component`
(`Connector_Generic:Conn_01x01` at `(60.96, y)`), `add_power_symbol` (`GND` at
`(40.64, y)`) and `batch_add_wire` (`(40.64, y)`-`(55.88, y)`); then
`add_schematic_component` (`Device:R` at `(53.34, 83.82)`) and
`edit_schematic_component` (`#PWR03` Value to `(43.18, 101.6)`). Nothing was edited by
hand. Resaved with KiCad 10.0.8:

```text
kicad-cli sch upgrade --force horizontal-power.kicad_sch
```

The resave kept every coordinate and UUID and added pin UUIDs. A second resave produced
identical bytes (SHA-256
`2be6bebba47e841f1088b1683f79fe158c5477b1a04e28a11f9f5e0c61de802c`).

## KiCad's answer (kicad-cli 10.0.8)

Before and after the resave, `kicad-cli sch export netlist` puts J1.1, J2.1 and J3.1 on
`GND` and each R1 pin on its own unconnected net. With KiCad's stock symbol library
table configured, `kicad-cli sch erc --severity-all` reports `pin_not_connected` on both
R1 pins and `power_pin_not_driven` on `#PWR01`; without it, ERC also reports one
`lib_symbol_issues` warning per symbol.
