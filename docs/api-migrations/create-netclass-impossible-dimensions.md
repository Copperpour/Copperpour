### `create_netclass` refuses impossible track, clearance and via sizes (minor release)

`create_netclass` used to save a class with a zero track width, a negative
clearance, or a via drill as large as its via diameter. It now refuses such a
call with `invalid_argument`, naming `trace_width`, `clearance` or `via_drill`,
and writes nothing. A missing project file, KiCad holding the board or the
project, or an unreadable project file is still reported first.

The check covers the class as it would be saved: the values the call names,
the ones an existing class keeps, the defaults a new class takes, and, for a
setting a named class leaves to the Default, the Default's. A class that
already holds an impossible value is refused until the call corrects it. A
new class other than `Default` takes a 0.8 mm via diameter, so a call that
gives it a `via_drill` of 0.8 mm or more must also pass a larger
`via_diameter`.
