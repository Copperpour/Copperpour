# Layer user-name fixture

`layer_user_name_kicad10.kicad_pcb` is KiCad 10.0.8's resave of
`add_layer_kicad10.kicad_pcb` after six `set_board_layer_name` calls.
`set_board_layer_name_writes_the_names_kicad_writes` in
`pcb_board/tests/layer_name_tests.rs` compares the board the calls write with this one,
byte for byte. Its SHA-256 is
`25b61eb29211e154144b1484c58b952b196ba28a0054335c4922beb58c3c43b4`.

The calls went through that test's served `tools/call` dispatch, on a copy of
`add_layer_kicad10.kicad_pcb`, in this order. KiCad 10.0.8 on Linux then resaved the
result with

```text
kicad-cli pcb upgrade --force board.kicad_pcb
```

and wrote the same bytes.

| Call: `layer`, `user_name` | `set_board_layer_name` wrote, and KiCad 10.0.8 too |
|---|---|
| `User.1`, `Fab Drawing` | `(39 "User.1" user "Fab Drawing")` |
| `In1.Cu`, `GND` | `(4 "In1.Cu" signal "GND")` |
| `Eco1.User`, `Notes` | `(21 "Eco1.User" user "Notes")`, where KiCad had `User.Eco1` |
| `User.2`, `Assembly Top` | `(41 "User.2" front "Assembly Top")` |
| `F.Cu`, `Top` | `(0 "F.Cu" signal "Top")` |
| `F.Cu`, `F.Cu` | `(0 "F.Cu" signal)`, as in the source |

KiCad writes a layer's user name quoted, after its type, and leaves it out when it is the
layer's own name (`PCB_IO_KICAD_SEXPR::formatBoardLayers`,
`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr.cpp`). Nothing else in the file changed.
