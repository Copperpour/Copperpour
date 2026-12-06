### `score_placement` returns `unscored` when no footprint was scored (minor release)

`score_placement` returned `verdict: "pass"` for a board on which no footprint could
be scored (`footprints_scored: 0`), for example when every footprint was skipped. It
now returns `verdict: "unscored"` in that case. `hard_fail`, `outline_missing` and
`outline_unproven` still take precedence. Treat `unscored` as not passed and read
`footprints_skipped` for the reason.
