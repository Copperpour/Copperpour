### `rename_project` takes the custom rules along (patch release)

`rename_project` used to leave `OLD.kicad_dru` behind. KiCad loads custom rules
by the board's name, so the renamed board was checked without them and nothing
said so. The file is now renamed with the others, its contents unchanged, and
listed in `files`.

A `NEW.kicad_dru` that is already there refuses the rename with `conflict`
before anything moves. That holds for a board without rules of its own too, since
KiCad would start applying the ones it found. Move or delete that file, then
rename again. If the board already has the new name and there is no
`OLD.kicad_dru`, a `NEW.kicad_dru` is that board's own: it stays as it is and
does not refuse the rename.

If an earlier rename left `OLD.kicad_dru` behind, rename it to match the board.
