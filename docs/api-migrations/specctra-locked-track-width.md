### `export_specctra_dsn` keeps the fraction of a locked track's width (patch release)

Issue #1996. The Rust writer rounded a locked track's width to whole micrometres, so a
6 mil (0.1524 mm) track became fixed copper 152 um wide. It now writes `152.4`, the
track's width to six figures, as KiCad 10 writes it. Whole-micrometre widths, KiCad's
native DSN and the manifest are unchanged. No change to calls is needed.
