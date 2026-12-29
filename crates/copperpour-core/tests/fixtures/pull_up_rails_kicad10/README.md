# Pull-up rails fixture

A two-sheet design whose resistors tie I2C and reset pins to a rail and to ground, neither
known by a usual name everywhere. The root, `pull_up_rails.kicad_sch`, holds the sensor
`U1` on the rail `IOVDD`; the child sheet `B` holds the counter `U2`, whose ground is a
net called `0V`, and the sensor `U3` with three resistor arrays: `RN1`
(`Device:R_Pack04`, four separate resistors), `RN2` (`Device:R_Network04`, four with a
common pin) and `RN3` (`Device:VoltageDivider`, two whose pins have no names).

## Provenance

Built through Copperpour 0.21 against KiCad's stock `Sensor_Humidity`, `4xxx`, `Device`
and `power` libraries, with `create_project`, `add_hierarchical_sheet`,
`batch_place_components`, `batch_connect_to_net` and `batch_add_power_symbol`. The
project's other files were then removed, and both sheets parsed and force-resaved by KiCad
10.0.8, one file at a time since `upgrade` converts only the file it is given:

```text
kicad-cli sch upgrade --force pull_up_rails.kicad_sch
kicad-cli sch upgrade --force B.kicad_sch
```

What is committed is that Eeschema serialization. A second resave is byte-identical.

## Oracle

`kicad-cli sch export netlist` on the root, KiCad 10.0.8:

| Net | Pins | Drawn as |
|---|---|---|
| `SDA` | U1.1, R1.2 | pulled up to `IOVDD` |
| `SCL` | U1.4, R2.1, R5.1 | tied to `GND` and to `COM`: no pull-up |
| `NRST` | U1.6 (`~{RESET}`), R3.1 | a global label on both sheets; R3, on `B`, ties it to `0V` |
| `/B/CLEAR` | U2.15 (`Reset`, active high), R4.1 | tied to `GND` |
| `/B/TIED` | U3.1 (`SDA`), U3.5 (`VDD`, `power_in`), RN1.1, RN1.8 | both ends of one resistor of RN1: no pull-up |
| `/B/RST3` | U3.6 (`~{RESET}`), RN1.2 | through RN1 to `/B/DRIVE` (RN1.7) alone: no pull-up |
| `/B/ENABLE` | RN1.6 | through RN1 to `0V` |
| `/B/SCL3` | U3.4 (`SCL`), RN2.2 | pulled up through RN2 to `IOVDD` |
| `PULLED` | RN1.4 | a global label; pulled up through RN1 to `IOVDD` |
| `DIVIDED` | RN3.2 | a global label; the tap of RN3, between `IOVDD` and `0V` |
| `IOVDD` | U1.5 (`VDD`, `power_in`), U2.16 (`VDD`, `power_in`), R1.1, RN1.5, RN2.1, RN3.1 | a global label on both sheets |
| `GND` | U1.8 (`VSS`, `power_in`), U1.9, R2.2, R4.2 | global power symbols on both sheets; on `B`, no part's ground pin |
| `COM` | R5.2 | KiCad's `GND` symbol with the value `COM`, and no part's pin beside R5's |
| `0V` | U2.8 and U3.8 (`VSS`, `power_in`), U3.9, R3.2, RN1.3, RN3.3 | a global label |

This is a specimen of those nets, not an ERC-clean circuit: nothing drives `IOVDD`, `GND`,
`COM` or `0V`, and the other pins of U1, U2, U3 and RN2 are left open.
