# Four-layer board with one test-point case per net

`test_points_kicad10.kicad_pcb` and KiCad's IPC-D-356 export of it,
`test_points_kicad10.d356`, are behind the `audit_test_points` tests
(`crates/copperpour-tools-design/src/tools/test_points/tests.rs`).

## What is on it

`U1` carries the nets; the other footprints are what a probe could reach. There is no
copper but the pads.

| Net | On `U1`, pin name and type | Reached at |
|---|---|---|
| `+3V3` | no name, `power_in` | `TP1`, a pad on the front |
| `Net-(U1-VBAT)` | `VBAT`, `power_in` | nothing |
| `GND` | `VSS`, `power_in` | `J1.2` |
| `/BTN` | `~{RESET}`, `input` | `TP2`, a pad on the back |
| `/SWD.SWDIO` | `PA13` | `TP3`, through-hole |
| `/SWD.SWCLK` | `PA14` | `J1.1`, a pin header |
| `/LED` | `PA5` | `X1`, a plain pad on the back whose field `Use` is `Probe here` |
| `/D3` | `~{HOLD}/~{RESET}/IO3` | nothing |
| `unconnected-(U1-TDO-Pad9)` | `TDO`, `output+no_connect` | nothing |
| `/SWO` | `PB3` | `TP4`, a pad with no solder mask opening |
| `VBUS` | not on `U1` | `J2.1`, a pad on each side with the test point pad property |

`TP5` and `J3`, a pad with that property, are on no net. As in KiCad 10's netlist, a
pad's `pinfunction` is its pin's name and the pad's number: `~{RESET}_4`. The footprints
named as KiCad's own are not copies of them: only the names match.

## Provenance

KiCad 10.0.8 on Linux, in one directory:

```sh
python3 test_points_kicad10.generate.py OUTDIR
```

The script writes the board's source, has `kicad-cli pcb upgrade --force` save it, and
exports it with `kicad-cli pcb export ipcd356`.

## Oracle: KiCad's IPC-D-356 export

Each pad's record gives the copper it can be reached on as `A00` (both sides), `A01`
(front) or `A04` (back, the fourth layer), and the sides its solder mask closes as `S0` to
`S3` (1 for the front, 2 for the back). `TP4`, for one:

```text
327/SWO             TP4   -1          A01X+048031Y-025984X0394Y0394R000 S3
```
