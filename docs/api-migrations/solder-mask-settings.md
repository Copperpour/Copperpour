### `get_solder_mask_settings` and `set_solder_mask_settings` read and set the board's solder mask settings (minor release)

Two new tools in `verification` cover Board Setup > Solder Mask/Paste, which KiCad
keeps in the board file's `(setup …)` rather than the project file.

`get_solder_mask_settings` takes `board` and reads the saved file. It returns
`solder_mask` with `expansion_mm` (`pad_to_mask_clearance`), `min_web_width_mm`
(`solder_mask_min_width`) and `allow_bridges_in_footprints`. It also returns
`overrides`: how many pads and footprints set their own mask margin, which the
board's expansion does not reach, and the stackup's mask colours.

`set_solder_mask_settings` takes `board` and any of `expansion_mm` (-1 to 1),
`min_web_width_mm` (0 to 10) and `allow_bridges_in_footprints`; a value left out
is kept. The default `dry_run` returns `before`, `after`, `changed` and a
`plan_revision` covering the board's path, the whole board file and the requested
values. Apply with `dry_run: false` and that revision as `expected_plan_revision`;
a board or request changed since the dry run refuses as `stale_target`. Before
writing, kicad-cli loads and saves a copy, and the write refuses as `plan_blocked`
unless KiCad reads back every value. The write replaces the file only while it
still holds the text the plan read, so a board another program saved in between
refuses as `conflict`. The written board is then read back; a readback that differs
is `mutation_outcome_uncertain`.

Both tools refuse a missing board as `file_not_found`, and refuse a board that does not
parse, lacks `(setup …)`, or holds unparsable mask values as `malformed_file`.
`plan_blocked` refuses a board saved in a format older than 20220815, the version that
added `allow_soldermask_bridges_in_footprints` (KiCad 7): the KiCad that wrote it refuses
the node. `plan_blocked` also refuses a valid board whose `(setup …)` block is not in
standard `(setup` form (for example, `( setup`), which `get_solder_mask_settings` still
reads; open and save the board in KiCad 10 or run `kicad-cli pcb upgrade --force`, then
retry. KiCad 10's IPC API has no command for these settings, so a board open in KiCad, or
opened while kicad-cli checks the copy, is refused as `conflict` or
`unsafe_file_fallback`; close it, or set the values in Board Setup.
