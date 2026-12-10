### `import_jlcpcb_part` preserves rectangular component-body outlines (patch release)

One solid EasyEDA layer-99 `SOLIDREGION` that traces an axis-aligned rectangle
with absolute `M` and `L` segments and a closing `Z` becomes an unfilled
outline on KiCad `F.Fab` at the source position. Repeated points and points
along an edge are allowed. This replaces the generated pad-based fabrication
outline. As in the generated outline, a chamfer on the corner nearest pin 1
marks pin 1. Pads, drills, silk, and the generated courtyard retain their
existing geometry.

The C2834716 and C6186 bundles name layer 99 `ComponentShapeLayer` and contain
body rectangles measuring 22 × 5 mm and 3.5 × 6.5 mm. KiCad's native EasyEDA
importer maps layer 99 to `User.3`. Copperpour uses `F.Fab` consistently
with its existing layer-99 track and circle mapping and its fabrication
outline convention. This retains the boundary of the source region on a
non-electrical drawing layer.

When such a region is present and the footprint is written,
`footprint_body_outline` reports `converted` with the destination layer, or
`unsupported` with the source record count and a reason. A later partial
failure carries the same report. A failed footprint write does not, because
its error already says whether the file changed. Other body shapes are
`unsupported` and keep the generated outline. When every copper pad is on the
back, the generated outline is on `B.Fab` and the body rectangle is not
written. Layer-99 tracks and circles still map to `F.Fab` there. Layer-100
lead artwork, layer-101 polarity markers, electrical regions, and curved,
rotated, or multi-contour bodies are outside this subset.
