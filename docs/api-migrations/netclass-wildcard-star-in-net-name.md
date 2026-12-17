### Netclass wildcards match net names that contain `*` (patch release)

A `*` in a wildcard pattern now stands for any run of characters even where the
net name has a `*` at the same position, so `CS*` matches `CS*_FLASH`.
Previously, the matcher could miss these nets. No argument changes are needed.
The corrected matcher is used by:

- `get_netclasses`, for `matched_nets` and `unmatched_patterns` of patterns
  assigned to an existing class, when the board's nets are readable.
- `get_placement_overview`, for project netclass groups and caller-supplied
  `net_groups` and `skip_nets` patterns.
- `plan_zone_stitching`, when resolving clearances, track widths and default via
  sizes.
- `move_schematic_objects_between_sheets` and `apply_schematic_split`, when
  checking whether a net rename keeps the project's netclass patterns.
- `list_net_lengths`, which now returns `invalid_argument` for
  `nets: ["CS*"]` if the saved board also names `CS*_FLASH`.
- `set_custom_rule`, `delete_custom_rule` and `list_custom_rules`, when checking
  a rule's layer clause against the board's layer names, so a layer pattern
  `SIG*` now names a user layer `SIG*_TOP`.

Patterns match names without a `*` as before.
