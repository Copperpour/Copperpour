# KiCad 10.99 `(transform ...)` footprint fixture

`kicad_10_99_transform_footprints.kicad_pcb` pins how a KiCad 10.99 nightly writes a
footprint's root placement as `(transform (translate x y) (rotate r) (scale 1 1))`
instead of `(at x y r)` (#74).

## Source and reduction

Two footprints were cut from a board saved by pcbnew 10.99.0 (macOS nightly):

- `RV1`, a through-hole potentiometer on `F.Cu` at (106.5, 139.5), rotated 90°.
- `C1`, an SMD 1206 capacitor on `B.Cu` at (116.25, 144), rotated 90°.

The library nickname, net names and UUIDs were replaced with neutral values. The file
was then resaved with `kicad-cli pcb upgrade --force` (KiCad 10.99.0), which added
the standard board scaffolding and kept both `(transform ...)` placements.

- Board format version: `20260901`
- Generator / version: `pcbnew` / `10.99`
- SHA-256: `2b143f795115e5ef311207b5b7ffde6fb3595eedd7b7232ccc9a4a33863c9f05`
