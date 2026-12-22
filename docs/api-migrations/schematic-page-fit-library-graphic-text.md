### `check_schematic_page_fit` and `check_schematic_overlaps` measure library-symbol graphic text (minor release)

Single-line quarter-turn `(text …)` items inside library symbols (for example the
vertical `"PSRAM"` annotation inside KiCad's `RF_Module:ESP32-S3-WROOM-1` symbol,
whose angle is stored in tenths of a degree) are now measured by
`check_schematic_page_fit` (at the default text pen) and by `check_schematic_overlaps`'s
own-field body check.

Sheets whose only previously unmeasured symbol item was ordinary library-symbol graphic
text now return `fits: true` or `fits: false` instead of `fits: null` with
`library_symbol_graphic_text_not_measured`, and no longer report
`unmeasured_symbol_geometry` in `field_own_overlap_unresolved`. Library `text_box` items,
non-quarter-turn angles, multiline text, markup, and non-default styles remain
unmeasured. Callers need no input changes.
