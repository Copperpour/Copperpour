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
  items, reflecting KiCad 11's matching rules. KiCad 10 keys keep their existing matching.

Tool arguments and responses for KiCad 10 projects are unchanged.

The tool remains read-only. KiCad 10 provides no supported API to add or remove
exclusions, and in KiCad 11.0.0-rc1 the next DRC run drops API-added exclusions and
restores removed ones. Write support stays open in #33.
