# R2 field visibility

In a new `field_hide_kicad10` project, Copperpour placed one `Device:R`
as R2 (`1.5K`) at (154.94, 123.19) mm, rotated 90 degrees, and set the
Value field's y coordinate to 127 mm. KiCad 10.0.8 saved the fixture with
`kicad-cli sch upgrade --force field_hide_kicad10.kicad_sch`. A second
resave on a copy produced identical bytes.

The regression hides, shows and hides Value on a copy of this save. The
inline, space-indented, compact CRLF and private-field inputs are variations
of `ecc83_multiunit.kicad_sch` made by the test, not KiCad output.
