### `list_net_lengths` reports KiCad's routed length of named nets (minor release)

A new tool in `verification`
([#1436](https://github.com/Copperpour/Copperpour/issues/1436)) takes `board`,
`nets`, one to 199 net names, and `net_groups`, an optional object naming two or more of
those nets per group. It returns `count`; `nets`, each with `net` and `length_mm`, the
length KiCad's DRC measures for a `length` rule; `pairs`, each pair of those nets KiCad
couples by name, with `positive`, `negative` and `skew_mm`, the positive net's length
less the negative's; `groups`, each with `name`, `longest`, `shortest` and `spread_mm`;
and `sources` and `source_evidence`. It runs kicad-cli's DRC on a copy of the saved board
and writes nothing to the project. A net a KiCad rule condition cannot name alone, one the
board does not have, or one KiCad gives no length (a net with no track, arc, via or pad,
or one of 2000 mm or more) is refused as `invalid_argument` on `nets`; a group naming a
net outside `nets` as `invalid_argument` on `net_groups`; a board that does not parse or a
project file that is not JSON as `malformed_file`.
