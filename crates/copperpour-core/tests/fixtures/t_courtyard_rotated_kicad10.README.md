# `t_courtyard_rotated_kicad10.kicad_pcb`

Generated and resaved with `kicad-cli pcb upgrade --force` (KiCad 10.0.8) on a 120 mm ×
120 mm board containing:

- `U1`: `RF_Module:ESP32-S3-WROOM-1`'s 8-segment `F.CrtYd` T-shaped courtyard placed at
  `(60, 60)` rotated `90°` (antenna bar spans `x ∈ [32.25, 53.25], y ∈ [36, 84]`;
  narrow body spans `x ∈ [53.25, 73.45], y ∈ [50.25, 69.75]`).
- `C1`: `Capacitor_SMD:C_0603_1608Metric` `F.CrtYd` rectangle placed at `(65, 44)` in
  the rotated module's clear upper-right notch (`x ∈ [53.25, 73.45], y ∈ [36, 50.25]`),
  inside `U1`'s axis-aligned bounding box but outside its courtyard polygon.

`kicad-cli pcb drc` (KiCad 10.0.8) reports zero `courtyards_overlap` violations on this
board.
