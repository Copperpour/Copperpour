### `export_specctra_dsn` keeps fractional micrometres in net-class rules (patch release)

The Rust DSN writer of `export_specctra_dsn` used to round each net class's
track width and clearance to whole micrometres, so a 6 mil (0.1524 mm) rule
became `(width 152)` and `(clearance 152)` in the DSN's structure rule and
net-class rules ([#1324](https://github.com/Copperpour/Copperpour/issues/1324)).
It now rounds them to the DSN's 0.1 µm resolution: `(width 152.4)` and
`(clearance 152.4)`. Nets whose rules used to round to the same whole
micrometre but differ at 0.1 µm now go in separate DSN classes, so
`routing_class_count` can be higher than before. Via diameters in the Rust
DSN, and via diameters and drills in the manifest, still round to whole
micrometres.

With `native_bridge_mode` `prefer` or `require`, a KiCad native DSN whose
class widths or clearances have a fraction used to be refused as not a whole
number: `require` returned `plan_blocked`, and `prefer` fell back to the
Rust DSN. Copperpour now rounds them to 0.1 µm and compares them with its own
rules, and keeps KiCad's DSN text. KiCad names a via by its size, so classes
with the same via share its name: the adopted manifest now lists that via
once. It used to list it once per class, and `plan_specctra_ses_import` and
`apply_specctra_ses` refused the repeated name. The native DSN's other checks
are unchanged.
