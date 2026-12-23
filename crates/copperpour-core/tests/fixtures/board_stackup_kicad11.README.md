# KiCad 11's stackup answer, with its color names (issue #1241)

`board_stackup_kicad11.ipc.bin` is what KiCad 11.0.0-rc1 answers `GetBoardStackup` with
for [`board_stackup_kicad10.kicad_pcb`](board_stackup_kicad10.README.md): the
`Any.value` of its `kiapi.board.commands.BoardStackupResponse`, unchanged.

KiCad 11 sends each color as the board's file holds it (`layer_color`, filled by
`BOARD_STACKUP::Serialize`). KiCad 10 sends an RGBA value instead, with no name.

| Entry | `layer_color` |
|---|---|
| F.SilkS, B.SilkS | `White` |
| F.Mask, B.Mask | `Green` |
| dielectric 1 | `FR4 natural` |
| F.Paste, F.Cu, B.Cu, B.Paste | none |

## Provenance

A copy of the board was opened on Linux by the `kicad/kicad:11.0.0-rc1` Docker image,
without a resave, and the answer was read from the socket on 2026-12-23:

```sh
kicad-cli api-server --socket /k/api.sock /k/board_stackup_kicad10.kicad_pcb
```

Redaction: none needed. The printable strings are the layer names, materials, colors
and finish of the board.

## sha256

`f0d8e3c9679a720521ae840792a9ff23d9ddd67faff4be987fddc4c1b1840bf7`
