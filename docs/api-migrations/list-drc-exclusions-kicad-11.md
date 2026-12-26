### `list_drc_exclusions` supports KiCad 11 exclusions (minor release)

`list_drc_exclusions` previously refused projects with KiCad 11 DRC exclusions as
`malformed_file` ([#33](https://github.com/Copperpour/Copperpour/issues/33)). It now
parses the `{"marker": {...}, "comment": "..."}` entries KiCad 11 saves under
`board.design_settings.drc_exclusions` in `.kicad_pro`.

For KiCad 11 entries:

- `exclusion` holds the stored `marker` object directly, from which KiCad 11 can omit
  `error_type`. KiCad 10 entries still return the key string, so callers reading
  `exclusion` should handle both objects and strings.
- `comment` holds the stored comment string, or `""` when KiCad omitted an empty comment.
- `finding_indexes` for an `unconnected_items` exclusion lists only findings with matching
  items, reflecting KiCad 11's matching rules. KiCad 10 keys keep their existing matching
  until KiCad 11 has saved the board, and are then matched on their items too.

Tool arguments, and responses for a board that KiCad 10 saved, are unchanged.

The tool remains read-only. `add_drc_exclusion` and `remove_drc_exclusion` edit the
exclusions of a board that KiCad 11 has saved; KiCad 10 provides no supported API for it.
