# A KiCad 11 board with microvia stacks

`via_stacks_kicad11.kicad_pcb` is a 6-layer board with microvia stacks and plated holes
used to check KiCad 11's `microvia_stack_depth` and `hole_aspect_ratio` custom rule
constraints (#2123).

## Provenance

1. `via_stacks.kicad_pcb` comes from KiCad's source tree (`qa/data/pcbnew`, tag
   `11.0.0-rc1`, GPL-3.0-or-later). KiCad 10.99 saved that board, in format 20260819.
2. `kicad-cli pcb upgrade --force` of the `kicad/kicad:11.0.0-rc1` Docker image (Linux)
   saved it again, in format 20261031.

The committed file is that output; nothing in it was edited by hand.

SHA-256: `52d611f5a9ae308f2eea725699becec10165ff8b966535598863a21c405dbd9d`

## What KiCad reports

Each row is one rule in the board's `.kicad_dru`, beside a probe rule whose assertion
always fails: `(constraint assertion "1mm < 0mm")`. The command was
`kicad-cli pcb drc --severity-all --format json`. In 11.0.0-rc1 the probe reported in
every row whose parser accepted the constraint, so KiCad had loaded the file.

| Constraint | KiCad 11.0.0-rc1 |
|---|---|
| `microvia_stack_depth (max 1)` | loaded; 1 `microvia_stack_depth` (`Stack is 2 hops deep, limit is 1`) |
| `microvia_stack_depth (max 1.4)` | loaded; 1 `microvia_stack_depth` (rounded to 1) |
| `microvia_stack_depth (max 1.5)` | loaded; 0 `microvia_stack_depth` (rounded to 2) |
| `microvia_stack_depth (max 2)` | loaded; 0 `microvia_stack_depth` |
| `microvia_stack_depth (max 0)` | loaded; 1 `microvia_stack_depth` (`limit is 0`) |
| `microvia_stack_depth (min 1)` | loaded; 0 `microvia_stack_depth` (silently ignored) |
| `microvia_stack_depth (opt 1)` | loaded; 0 `microvia_stack_depth` (silently ignored) |
| `microvia_stack_depth` | loaded; 0 `microvia_stack_depth` (silently ignored) |
| `microvia_stack_depth (max 1mm)` | refused (`rc=3`, syntax error) |
| `hole_aspect_ratio (max 1.349)` | loaded; 4 `hole_aspect_ratio` (2 at 1.35, 2 at 5.70) |
| `hole_aspect_ratio (max 1.3496)` | loaded; 2 `hole_aspect_ratio` (rounded to 1.350) |
| `hole_aspect_ratio (max 1.350)` | loaded; 2 `hole_aspect_ratio` (2 at 5.70) |
| `hole_aspect_ratio (max 8)` | loaded; 0 `hole_aspect_ratio` |
| `hole_aspect_ratio (max 0)` | loaded; 0 `hole_aspect_ratio` (silently skipped) |
| `hole_aspect_ratio (max -1)` | loaded; 0 `hole_aspect_ratio` (silently skipped) |
| `hole_aspect_ratio (min 0.5)` | loaded; 0 `hole_aspect_ratio` (silently ignored) |
| `hole_aspect_ratio (opt 0.5)` | loaded; 0 `hole_aspect_ratio` (silently ignored) |
| `hole_aspect_ratio` | loaded; 0 `hole_aspect_ratio` (silently ignored) |
| `hole_aspect_ratio (max 8mm)` | refused (`rc=3`, syntax error) |

KiCad 10.0.9 cannot open this board. Beside `specctra_two_resistors.kicad_pcb`, each of
`microvia_stack_depth (max 2)` and `hole_aspect_ratio (max 8)` silenced the probe: KiCad
10 dropped the file.
