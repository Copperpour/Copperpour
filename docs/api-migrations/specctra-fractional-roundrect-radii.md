### `export_specctra_dsn` keeps fractional roundrect radii (patch release)

Issue #1936. Two equal-sized pads with corner radii of 250.2 and 250.7 µm used
to share a key because both radii were truncated to 250 µm. KiCad wrote two
padstacks, so native adoption refused the DSN with
`native DSN maps one pad geometry to inconsistent padstacks`.

The exporter now compares radii in nanometres. With `native_bridge_mode: "require"`
the example exports successfully, and `"prefer"` can use the native DSN. The Rust
writer also keeps the radii distinct, so `copperpour_pad_*` numbers can shift.
The copper check for a drilled pad now uses the same precision.

No call changes are needed. The manifest still records whole micrometres in
`corner_radius_um`. Use the padstack names to distinguish the two pads.
