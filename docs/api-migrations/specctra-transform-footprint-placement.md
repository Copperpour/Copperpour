### Board readers accept KiCad 10.99 `(transform ...)` footprint placements (patch release)

KiCad 10.99 nightlies write a footprint's position as
`(transform (translate x y) (rotate r) (scale 1 1))` instead of `(at x y r)`.
`export_specctra_dsn` no longer fails on such boards with `footprint has no position`,
and courtyard, bounds, pad, placement, verification and closed-board move and flip
tools now see those footprints. A `(transform ...)` that is not a rigid move (a
non-unit or mirroring scale, a `(flip ...)` entry, or both forms at once) is refused;
`get_footprint_pads` refuses it with `malformed_file`. No caller action is needed.
