### `add_zone` sets thermal relief and island removal; `list_zones` lists zone settings (minor release)

`add_zone` and its alias `add_copper_pour` take `thermal_gap` and `thermal_spoke_width` in
mm, and `island_removal` (`always`, `never` or `area`) with, for `area` only,
`min_island_area_mm2`. `pad_connection` also takes `thermal_pth`: thermal reliefs on
plated through-hole pads, other pads solid. Left out, each is KiCad's default for a new
zone, as the tool sent before (0.5 mm, 0.5 mm and `always`), but for the spoke width
below; `area` without an area takes KiCad's 10 mm². The response is unchanged;
`list_zones` reads the settings back.

KiCad's fill draws no thermal spoke narrower than the zone's minimum width. A
`thermal_spoke_width` left out is therefore `min_width` where that is wider than 0.5 mm,
where before it was 0.5 mm; one given narrower than `min_width` is refused, as KiCad's
zone dialog refuses it.

`list_zones` gives each copper zone its `priority`, `clearance`, `min_width`,
`pad_connection`, `thermal_gap`, `thermal_spoke_width`, `island_removal` and
`min_island_area_mm2`, named as `add_zone`'s arguments, and so does the zone row
`delete_zone` returns. From a saved board, a setting KiCad's parser defaults when the
file leaves it out reads that default (`priority` 0, `pad_connection` `thermal`,
`island_removal` `always`); a clearance, minimum width, thermal value or island area the
file leaves out reads null, as does a value `add_zone` does not name, live or saved.
`min_island_area_mm2` is null unless `island_removal` is `area`. Rule-area rows are
unchanged.
