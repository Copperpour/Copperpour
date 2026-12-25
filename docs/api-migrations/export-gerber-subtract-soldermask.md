### `export_gerber` and `export_manufacturing_package` can clear silkscreen from pads with `subtract_soldermask` (minor release)

Both tools take an optional `subtract_soldermask`, `false` by default. With `true`,
the silkscreen is cleared wherever the solder mask is open, as KiCad's "Subtract
soldermask from silkscreen" plot option does. Only the silkscreen files change, and
the mask layers don't have to be among the exported ones.

The setting saved in the board by KiCad's Plot dialog is not used, as before:
`kicad-cli` ignores it for these exports. Pass `subtract_soldermask: true` for a
board that relies on it.

`export_gerber`'s response and the `gerber` entry in
`export_manufacturing_package`'s `files_generated` gain `subtract_soldermask`.
Without the argument, the exported files are unchanged.
