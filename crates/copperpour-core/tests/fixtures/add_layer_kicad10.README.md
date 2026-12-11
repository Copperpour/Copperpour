# `add_layer` ids fixture

`add_layer_kicad10.kicad_pcb` is KiCad 10.0.8's resave of
`specctra_two_resistors.kicad_pcb` after seven `add_layer` calls.
`add_layer_writes_the_ids_and_types_kicad_writes` in
`pcb_board/tests/layers_block_tests.rs` compares the layer table `add_layer` writes with
this one. Its SHA-256 is
`2858ead51b07026e83ba692cb4dc424fa905872c4637638e7c2d60e3cab96b48`.

The calls went through that test's served `tools/call` dispatch, on a copy of
`specctra_two_resistors.kicad_pcb`, in this order. KiCad then resaved the result with

```text
kicad-cli pcb upgrade --force board.kicad_pcb
```

| Call | `add_layer` wrote | KiCad 10.0.8 wrote |
|---|---|---|
| `User.1` | `(39 "User.1" user)` | the same |
| `In1.Cu` | `(4 "In1.Cu" signal)` | the same |
| `In2.Cu`, `layer_type` `power` | `(6 "In2.Cu" power)` | the same |
| `Eco1.User` | `(21 "Eco1.User" user)` | `(21 "Eco1.User" user "User.Eco1")` |
| `User.2`, `layer_type` `front` | `(41 "User.2" front)` | the same |
| `In3.Cu`, `layer_type` `jumper` | `(8 "In3.Cu" jumper)` | the same |
| `In4.Cu`, `layer_type` `mixed` | `(10 "In4.Cu" mixed)` | the same |

KiCad does not read these ids: it takes the first and last entries of the leading copper
run as `F.Cu` and `B.Cu` and every other entry by name (`parseLayers`,
`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr_parser.cpp`), then writes each layer's
`PCB_LAYER_ID` (`include/layer_ids.h`), so an id `add_layer` got wrong differs from this
file. The resave also moved the four copper layers into the copper run and `Eco1.User`
among the technical layers, gave `Eco1.User` its display name, and wrote LF where the
source has CRLF; nothing else changed.

The calls add four copper layers, so the copper run KiCad writes has six. KiCad loads only
an even copper count of at least two (`parseLayers`), and reloads this file into the same
bytes.
