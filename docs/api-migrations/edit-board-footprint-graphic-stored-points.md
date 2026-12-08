### `edit_board_footprint_graphic` keeps a repeated closing point and reports the stored count (patch release)

A polygon sent to `edit_board_footprint_graphic` whose last point repeats its first lost
that point: KiCad's API dropped it, yet the reply's `points` still counted it, so the
edit looked applied while the placed footprint kept differing from its library (#1289).
Such an outline now goes out open with every point, as placement has sent footprint
polygons since v0.19.0, and KiCad 10.0.8 keeps the point. When KiCad holds the outline
that way after the edit, the reply carries the `lib_footprint_mismatch_until_reopen`
diagnostic those tools return: save the board, reopen it, then run DRC.

`points` is now the number of points KiCad holds for the graphic, read back after the
edit, rather than the number sent. If that readback fails, the call returns
`mutation_outcome_uncertain` instead of success: KiCad accepted the edit, so call
`list_board_footprint_graphics` before retrying.
