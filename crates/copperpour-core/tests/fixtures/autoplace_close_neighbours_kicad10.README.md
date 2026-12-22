# `autoplace_close_neighbours_kicad10.kicad_sch`

Minimal KiCad 10 schematic resaved with `kicad-cli sch upgrade --force` (KiCad 10.0.8)
reproducing issue #1745:

- `R1`: `Device:R` rotated `90°` at `(147.32, 274.32)`.
- `R2`: `Device:R` rotated `0°` at `(160.02, 278.13)` with value `"10k 0.1%"` and
  initial `(justify left)` on `Reference` and `Value` (overlapping its own body).
- `C1`: `Device:C` rotated `0°` at `(170.18, 278.13)`.
