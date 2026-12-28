### Solder mask settings cover the mask to copper clearance (minor release)

Issue #1988. `set_solder_mask_settings` takes `mask_to_copper_clearance_mm` (0 to 25),
Board Setup's "Solder mask to copper clearance". It stands in the sibling `.kicad_pro`, so
set it in a call of its own: beside `expansion_mm`, `min_web_width_mm` or
`allow_bridges_in_footprints` the call returns `invalid_argument`.

`get_solder_mask_settings` reports it in `solder_mask` under the same name, 0 where the
project holds none, and names `project_file` for it in `sources`. As it now reads the
project too, it returns `malformed_file` for one it cannot read the value from, and a
KiCad lock on the project shows in `source_evidence`.
