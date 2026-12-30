# A KiCad 11 board with net chains

`net_chains_kicad11.kicad_pcb` is a board with two net chains, `CHAIN_1` and `CHAIN_2`.
Each joins three nets through two series resistors (#1898).

## Provenance

1. `test_drc_net_chain_tuning_profiles.kicad_pcb` and its project come from KiCad's
   source tree (`qa/data/pcbnew/drc_net_chain_tuning_profiles`, tag `11.0.0-rc1`,
   GPL-3.0-or-later). KiCad 10.99 saved that board, in format 20260624.
2. `kicad-cli pcb upgrade --force` of the `kicad/kicad:11.0.0-rc1` Docker image (Linux)
   saved it again, in format 20261031.

The committed file is that output; nothing in it was edited by hand.

SHA-256: `72011cbd9829ce39a7c4cce561b5019cee4f4a82e17d8a730948ddd0b766d236`

## What KiCad reports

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
