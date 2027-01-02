# KiCad 11 schematic and board with net chains

`net_chains_kicad11.kicad_pcb` and `net_chains_kicad11.kicad_sch` have two net chains,
`CHAIN_1` and `CHAIN_2`. Each joins three nets through two series resistors (#1898).

## Provenance

### Board (`net_chains_kicad11.kicad_pcb`)

1. `test_drc_net_chain_tuning_profiles.kicad_pcb` and its project come from KiCad's
   source tree (`qa/data/pcbnew/drc_net_chain_tuning_profiles`, tag `11.0.0-rc1`,
   GPL-3.0-or-later). KiCad 10.99 saved that board, in format 20260624.
2. `kicad-cli pcb upgrade --force` of the `kicad/kicad:11.0.0-rc1` Docker image (Linux)
   saved it again, in format 20261031.

The committed file is that output; nothing in it was edited by hand.

SHA-256: `72011cbd9829ce39a7c4cce561b5019cee4f4a82e17d8a730948ddd0b766d236`

### Schematic (`net_chains_kicad11.kicad_sch`)

`test_drc_net_chain_tuning_profiles.kicad_sch` comes verbatim from KiCad's source tree
(`qa/data/pcbnew/drc_net_chain_tuning_profiles`, tag `11.0.0-rc1`, GPL-3.0-or-later),
saved by KiCad 10.99 in format 20260722. Nothing in it was edited by hand.

`kicad-cli sch upgrade --force` of `kicad/kicad:11.0.0-rc1` was deliberately **not** run:
in 11.0.0-rc1 it rewrites the file to format 20261130 and drops both `(net_chain ...)`
blocks.

SHA-256: `66f9ec9aa2d160f59a9bff2a62bd4ddc468eabea8b126ec44a961fbd74962745`

## Schematic netlist oracle

`kicad-cli sch export netlist --format kicadsexpr` of `kicad/kicad:11.0.0-rc1` (with the
matching `test_drc_net_chain_tuning_profiles.kicad_pro` beside the schematic) exports:

| Chain | `net_class` | `members` | `terminal_pins` |
|---|---|---|---|
| `CHAIN_1` | `CHAIN_NC_1` | `Net-(R1-Pad1)`, `Net-(R1-Pad2)`, `Net-(R2-Pad2)` | `U2`/`6`, `U1`/`6` |
| `CHAIN_2` | `CHAIN_NC_2` | `Net-(R3-Pad1)`, `Net-(R3-Pad2)`, `Net-(R4-Pad2)` | `U3`/`6`, `U4`/`6` |

## Board net chains

`net_chains_kicad11.kicad_pcb` stores two `(net_chain ...)` entries inside `(net_chains
...)`, with no `(terminal_pad ...)` entries:

| Chain | `members` |
|---|---|
| `CHAIN_1` | `Net-(R1-Pad1)`, `Net-(R1-Pad2)`, `Net-(R2-Pad2)` |
| `CHAIN_2` | `Net-(R3-Pad1)`, `Net-(R3-Pad2)`, `Net-(R4-Pad2)` |

## What KiCad reports for custom rules

Each row is one rule in the board's `.kicad_dru`, beside a probe rule whose assertion
always fails: `(constraint assertion "1mm < 0mm")`. The command was
`kicad-cli pcb drc --severity-all --format json`. In 11.0.0-rc1 the probe reported in
every row but the refused one, so KiCad had loaded the file.

| Constraint | KiCad 11.0.0-rc1 |
|---|---|
| `net_chain_length (max 1mm)` | 2 `length_out_of_range`, one per chain, actual 15.5 mm |
| `net_chain_length (max 1000mm)` | nothing |
| `stub_length (max 0.1mm)` | 6 `net_chain_stub_length` |
| `return_path (layer "B.Cu") (net "GND")` | 6 `net_chain_return_path` |
| `return_path (layer "B.Cu")` | 6 `net_chain_return_path` |
| `return_path (layer "F.Cu") (layer "B.Cu")` | 6 `net_chain_return_path`, on `B.Cu` |
| `return_path` | nothing |
| `return_path (layer "No.Cu")` | nothing |
| `return_path (foo "No.Cu")` | nothing |
| `return_path (layer "B.Cu") (foo (bar) baz)` | 6 `net_chain_return_path` |
| `return_path (foo (bar))` | the file is refused: `Missing '('` |
| `net_chain_length (opt 0.1mm)` | nothing |
| `stub_length (opt 0.1mm)`, `stub_length` | nothing |
| `net_chain_length (max 1ps)`, `stub_length (max 1ps)` | 1 `length_out_of_range`, 2 `net_chain_stub_length` |

KiCad 10.0.9 cannot open this board. Beside `specctra_two_resistors.kicad_pcb`, each of
`net_chain_length (max 1mm)`, `stub_length (max 1mm)` and `return_path (layer "B.Cu")`
silenced the probe: KiCad 10 dropped the file.
