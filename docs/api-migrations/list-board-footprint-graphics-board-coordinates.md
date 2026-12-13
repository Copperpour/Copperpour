### `list_board_footprint_graphics` takes `coordinates` to list points on the board (minor release)

`list_board_footprint_graphics` listed a placed footprint's graphics only in
footprint-local millimetres, so no tool said where one stands on the board, such as where
a card-edge connector's `Edge.Cuts` lines end. It now takes an optional `coordinates`
([#1449](https://github.com/Copperpour/Copperpour/issues/1449)), `footprint` (the
default) or `board`. `board` returns each point as KiCad holds it, in board-absolute
millimetres; `footprint` lists the points as before. The response names the frame used in
`coordinates`, beside `count`, `reference` and `graphics`. Any other value is refused as
`invalid_argument` on `coordinates` before KiCad is asked.
`edit_board_footprint_graphic` still takes footprint-local `points`; do not send it a
point listed with `board`.
