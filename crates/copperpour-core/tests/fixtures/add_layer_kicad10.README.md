# `add_layer` ids fixture

`add_layer_kicad10.kicad_pcb` is KiCad 10.0.8's resave of
`specctra_two_resistors.kicad_pcb` after seven `add_layer` calls that add eleven layers.
`add_layer_writes_the_ids_and_types_kicad_writes` in
`pcb_board/tests/layers_block_tests.rs` compares the layer table `add_layer` writes with
this one. Its SHA-256 is
`25b2ee5ddd847fc8aa3fd28a036ed4485757940550cd5c2561e9df98c7d48589`.

The calls went through that test's served `tools/call` dispatch, on a copy of
`specctra_two_resistors.kicad_pcb`, in this order, inner copper in pairs with `layer_names`
(#1426). KiCad 10.0.8 on Linux then resaved the result with

```text
kicad-cli pcb upgrade --force board.kicad_pcb
```

| Call | `add_layer` wrote | KiCad 10.0.8 wrote |
|---|---|---|
| `User.1` | `(39 "User.1" user)` | the same |
| `In1.Cu` and `In2.Cu` | `(4 "In1.Cu" signal)`, `(6 "In2.Cu" signal)` | the same |
| `Eco1.User` | `(21 "Eco1.User" user)` | `(21 "Eco1.User" user "User.Eco1")` |
| `User.2`, `layer_type` `front` | `(41 "User.2" front)` | the same |
| `In3.Cu` and `In4.Cu`, `layer_type` `power` | `(8 "In3.Cu" power)`, `(10 "In4.Cu" power)` | the same |
| `In5.Cu` and `In6.Cu`, `layer_type` `jumper` | `(12 "In5.Cu" jumper)`, `(14 "In6.Cu" jumper)` | the same |
| `In7.Cu` and `In8.Cu`, `layer_type` `mixed` | `(16 "In7.Cu" mixed)`, `(18 "In8.Cu" mixed)` | the same |

KiCad does not read these ids: it takes the first and last entries of the leading copper
run as `F.Cu` and `B.Cu` and every other entry by name (`parseLayers`,
`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr_parser.cpp`), then writes each layer's
`PCB_LAYER_ID` (`include/layer_ids.h`), so an id `add_layer` got wrong differs from this
file. `add_layer` writes copper into the leading copper run, in KiCad's front-to-back
order, and the resave keeps it there in that order; the test compares the order too. The
resave moved `Eco1.User` among the technical layers, gave it its display name, and wrote LF
where the source has CRLF; nothing else changed. KiCad 10.0.8 on Windows writes the same
table, with CRLF.

The calls add eight copper layers, so the copper run KiCad writes has ten. KiCad loads
only an even copper count of at least two (`parseLayers`), and reloads this file into the
same bytes.
