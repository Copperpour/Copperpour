### `get_board_2d_view` renders into an isolated temporary directory (patch release)

`get_board_2d_view` no longer writes a temporary `<board>.render.png` file beside
the board file. Each call now renders into a unique directory under the OS
temporary directory and removes it via a drop guard on both success and failure.

Concurrent `get_board_2d_view` calls on the same board no longer clobber each
other, failed renders leave no stray file in the project directory, and boards in
read-only directories can now be inspected. Tool arguments, response fields, and
error kinds are unchanged.

KiCad itself may still create `<board>.kicad_prl` beside the board: `kicad-cli pcb
render` 10.0.9 writes it when the project directory is writable and has no such file.
