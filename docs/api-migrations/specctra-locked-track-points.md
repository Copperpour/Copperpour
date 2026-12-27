### `export_specctra_dsn` keeps the fraction of locked track and via positions (patch release)

Issue #1998. The Rust writer rounded a locked track's end points and a locked via's
position to whole micrometres, so the router saw that copper up to 0.5 um per axis off the
board's. It now writes micrometres to six figures, as KiCad 10 does: 95.1236 mm is
`95123.6`. Coordinates of 1000 mm and over, once written to the micrometre, have six
figures too. A locked track is refused as zero length when both its ends are written as
the same point. Some tracks shorter than 1 um that were refused are now exported, and a
track of a few um at 1000 mm or beyond, or of about 1 um beyond 100 mm, can now be
refused. KiCad's native DSN and the manifest are unchanged. No change to calls is needed.
