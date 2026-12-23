### `get_board_info` reports the open board's page on KiCad 11 (minor release)

`get_board_info` read `paper` and `paper_size_mm` from the saved file even when
KiCad had the board open, so an unsaved change in Page Settings was missing. On
KiCad 11 they now come from the open board, and `sources.paper` is `ipc`. The
names and units are the same as before.

KiCad 10's API has no page settings. There the values still come from the saved
file, with `sources.paper` as `saved_board`, or `unavailable` and null values
when that file cannot be read. If KiCad fails to answer for another reason, the
call returns the error, as it does for the title block, layers and nets.

The new `portrait` field gives the page's orientation from the same source, as
`set_board_page` reports it. A custom (`User`) page is portrait when it is
taller than it is wide.
