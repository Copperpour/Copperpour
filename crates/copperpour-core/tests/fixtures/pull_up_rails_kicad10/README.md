# Pull-up rails fixture

A two-sheet design whose resistors tie I2C and reset pins to a rail and to ground, neither
known by a usual name everywhere. The root, `pull_up_rails.kicad_sch`, holds the sensor
`U1` on the rail `IOVDD`; the child sheet `B` holds the counter `U2`, whose ground is a
net called `0V`.

## Provenance

Built through Copperpour 0.21.0 against KiCad's stock `Sensor_Humidity`, `4xxx`, `Device`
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
| `IOVDD` | U1.5 (`VDD`, `power_in`), U2.16 (`VDD`, `power_in`), R1.1 | a global label on both sheets |
| `GND` | U1.8 (`VSS`, `power_in`), U1.9, R2.2, R4.2 | global power symbols on both sheets; on `B`, no part's ground pin |
| `COM` | R5.2 | KiCad's `GND` symbol with the value `COM`, and no part's pin beside R5's |
| `0V` | U2.8 (`VSS`, `power_in`), R3.2 | a global label |

This is a specimen of those nets, not an ERC-clean circuit: nothing drives `IOVDD`, `GND`,
`COM` or `0V`, and U1's and U2's other pins are left open.
