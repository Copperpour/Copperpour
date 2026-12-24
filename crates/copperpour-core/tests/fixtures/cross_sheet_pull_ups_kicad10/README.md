# Cross-sheet pull-ups fixture

A two-sheet design whose I2C and reset nets differ in how they cross sheets. The root,
`cross_sheet_pull_ups.kicad_sch`, holds the sensor `U1`; the child sheet `B` holds the
pull-up resistors `R1`, `R2` and `R3`, each from `+3V3`.

## Provenance

Built through Copperpour 0.21.0 against KiCad's stock `Sensor_Humidity`, `Device` and
`power` libraries, with `create_project`, `add_hierarchical_sheet`,
`add_schematic_component`, `add_schematic_net_label` and `add_power_symbol`. The project's
other files were then removed, and both sheets parsed and force-resaved by KiCad 10.0.8,
one file at a time since `upgrade` converts only the file it is given:

```text
kicad-cli sch upgrade --force cross_sheet_pull_ups.kicad_sch
kicad-cli sch upgrade --force B.kicad_sch
```

What is committed is that Eeschema serialization. A second resave is byte-identical.

## Oracle

`kicad-cli sch export netlist` on the root, KiCad 10.0.8:

| Net | Pins | Drawn as |
|---|---|---|
| `SDA` | U1.1, R1.2 | a global label on both sheets: one net, pulled up on `B` |
| `/SCL` | U1.4 | a local label on the root: no pull-up |
| `SCL` | R2.2 | a global label on `B`: another net than `/SCL` |
| `NRST` | U1.6 | a global label on the root: no pull-up |
| `/B/NRST` | R3.2 | a local label on `B`: another net than `NRST` |
| `+3V3` | U1.5, R1.1, R2.1, R3.1 | global power symbols on both sheets |
| `GND` | U1.8, U1.9 | a global power symbol |

This is a specimen of those nets, not an ERC-clean circuit: U1's `ADDR`, `ALERT` and `R`
pins are left open, and ERC reports `same_local_global_label` for `SCL` and `NRST`.
