### Schematic overlap checks report fields overlapping their own symbol (minor release)

`check_schematic_overlaps` and `check_placement` can now return `field_own_body_overlap`
and `field_own_pin_overlap` in `overlaps`. The `a` object identifies the visible Reference
or Value by `symbol_uuid`, `unit`, and `field`, and `b.pin_number` names the pin for a pin
finding. The check compares the text run with each body shape's enclosed area and
stroke, or the visible pin stem, using the saved rotation, mirror, unit, and body
style. Open, unfilled shapes count only at the stroke. It honors rounded corners,
approximates arcs and Bézier curves with chords, and leaves patterned shapes
unresolved. Where no width is saved it uses KiCad's default pen. It does not compare
individual letter outlines or pin decorations; the shortened straight lead on a
decorated pin is checked using KiCad's default pin symbol size. The check does not
read plot settings from the project file.

`overlap_count` includes these findings, so an unchanged saved sheet that previously
reported zero overlaps can now report a positive count. A cleanup loop that cannot
move fields can retain its previous stop condition by excluding rows whose `type`
is `field_own_body_overlap` or `field_own_pin_overlap`, then counting the remaining
`overlaps` rows. Handle or report the excluded findings separately as field placement
issues.

Treat entries in `field_own_overlap_unresolved` as incomplete, even if the tool found no
overlaps for that field. These entries can also accompany findings from the geometry the
tool could measure. The tools still read only the saved sheet. No arguments, field
placements, autoplace previews, or layout scores change.
