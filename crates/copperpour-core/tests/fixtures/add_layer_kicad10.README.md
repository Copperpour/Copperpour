# `add_layer` ids fixture

`add_layer_kicad10.kicad_pcb` is KiCad 10.0.8's resave of
`specctra_two_resistors.kicad_pcb` after five `add_layer` calls.
`add_layer_writes_the_ids_and_types_kicad_writes` in
`pcb_board/tests/layers_block_tests.rs` compares the layer table `add_layer` writes with
this one.

The calls went through the served `tools/call` dispatch of the build before #907's fix
(`main` at `34f1ea3`), on a copy of `specctra_two_resistors.kicad_pcb`, in this order.
KiCad then resaved the result with

```text
kicad-cli pcb upgrade --force board.kicad_pcb
```

| Call | That build wrote | KiCad 10.0.8 wrote |
|---|---|---|
| `User.1` | `(4 "User.1" signal)` | `(39 "User.1" user)` |
| `In1.Cu` | `(6 "In1.Cu" signal)` | `(4 "In1.Cu" signal)` |
| `In2.Cu`, `layer_type` `power` | `(8 "In2.Cu" power)` | `(6 "In2.Cu" power)` |
| `Eco1.User` | `(10 "Eco1.User" signal)` | `(21 "Eco1.User" user "User.Eco1")` |
| `User.2`, `layer_type` `front` | `(12 "User.2" front)` | `(41 "User.2" front)` |

KiCad does not read these ids: it takes the copper entries by position and every other
entry by name (`parseLayers`, `pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr_parser.cpp`),
then writes each layer's `PCB_LAYER_ID` (`include/layer_ids.h`). The resave also moved the
two copper layers into the copper run, gave `Eco1.User` its display name, and wrote LF
where the source has CRLF; nothing else changed.
