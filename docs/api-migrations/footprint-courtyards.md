### `list_footprint_courtyards` lists footprints with their courtyards (minor release)

A new tool in `placement`
([#1275](https://github.com/Copperpour/Copperpour/issues/1275)) takes `board` and
`references`, and `board_source` as `score_placement` does. It returns `count` and
`courtyards`, a row per footprint: `reference`, `layer`, `x`, `y`, `rotation` and
`locked`, the box its F.CrtYd and B.CrtYd artwork covers on the board (`bbox`,
`x_min` to `y_max` in mm), and the same box about its anchor at rotation 0
(`local_bbox`), as `score_placement` measures them. A footprint with no courtyard is
measured by its pads, and one with no pads by its anchor; `bbox_source` is
`courtyard`, `pads_fallback` or `anchor_only`. A reference several footprints share
lists each, in board order. A reference not on the board is refused as
`invalid_argument` on `references`. A footprint whose position, side, courtyard or
pads cannot be read is not measured, and its reference is named in
`unreadable_references`. `check_clearance` measures two footprints' drawn
courtyards; this lists any number, with their size.
