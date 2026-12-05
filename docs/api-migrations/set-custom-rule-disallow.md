### `set_custom_rule` writes `disallow` (minor release)

A constraint's `type` may now be `disallow`
([#1203](https://github.com/Copperpour/Copperpour/issues/1203)), with `items`, one
or more of the item types KiCad's rule parser reads: `track`, `via`,
`through_via`, `blind_via`, `buried_via`, `micro_via`, `pad`, `zone`, `text`,
`graphic`, `hole` and `footprint`. The tool writes them in the order given, as
`(constraint disallow track via zone)`, and KiCad's DRC reports an error for an
item of those types that matches the rule's condition. A `disallow` without
`items`, or with `min`, `opt` or `max`, and `items` on any other type are refused
as `invalid_argument` on that field, writing nothing. `disallow` was refused
before by the schema. `zone_connection`, `min_resolved_spokes`, `assertion` and
`solder_paste_rel_margin` are still not written.
