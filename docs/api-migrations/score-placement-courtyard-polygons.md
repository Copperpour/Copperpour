### `score_placement` checks closed courtyard polygons instead of only bounding boxes (patch release)

`score_placement` previously tested same-side `courtyard_overlap` hard failures using
only axis-aligned courtyard bounding boxes. Non-rectangular L- or T-shaped courtyards
(such as KiCad's stock `RF_Module:ESP32-S3-WROOM-1`, whose 8-line `F.CrtYd` forms a T
with open notches beside the module body) therefore triggered false `courtyard_overlap`
hard failures for parts placed cleanly in the notch, even when KiCad DRC found no
overlaps.

`FootprintCourtyard` now preserves closed polygonal courtyard outlines (`fp_rect`,
`fp_poly`, and chained closed `fp_line` loops) in board coordinates, and
`score_placement` confirms exact polygon-interior intersection after the AABB prefilter
(falling back conservatively to `bbox` for open lines, curved shapes, or pad-fallback
courtyards). Callers need no input changes.
