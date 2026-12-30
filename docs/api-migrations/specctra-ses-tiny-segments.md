### `plan_specctra_ses_import` and `apply_specctra_ses` drop tiny segments (patch release)

`plan_specctra_ses_import` and `apply_specctra_ses` used to refuse a session with
`malformed_file` when a wire repeated a point, and imported segments too short for a DSN
to write as two points (six significant figures in micrometres). Once locked, those
segments made the next `export_specctra_dsn` refuse the board.

Both tools now leave out any segment whose ends a DSN writes as the same point, without
moving any other point, track or via. `track_count` and `tracks` no longer include them.
Both responses always carry `dropped_track_count` (0 when none were left out), and
`plan_specctra_ses_import` adds `dropped_tracks` in the same shape as `tracks` (`[]`
when empty). A board that already holds such locked segments is still refused by
`export_specctra_dsn`. Delete those segments first.
