### `run_drc` and `get_drc_violations` can check the open board (minor release)

Issue #1896. With `live_board: true`, both run KiCad 11's own DRC on the board open in the
PCB Editor, unsaved changes included, and save nothing. `source` is then `ipc`. `sources`
is an object whose `board` and `drc` are `ipc`; it also has `custom_rules`, set to
`custom_rules_file`, when a `.kicad_dru` file is beside the board. `schematic_parity` is
`null` because the check leaves it out, and each item's `pos` is `null`. The editor's DRC
markers are replaced by those of the run. KiCad 10 answers `unsupported_capability`.
`sync_live_board`, `refill_zones` and `skip_creepage` cannot be combined with it.

Without `live_board`, both tools work as before. No existing call needs to change.
