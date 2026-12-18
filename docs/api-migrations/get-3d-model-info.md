### New tool `get_3d_model_info` and `rotate` sign clarification (minor release)

Added read-only tool `get_3d_model_info` to the `model_3d` toolset (permitted through
`call_tool` without write permission). It parses an ISO-10303-21 STEP (`.step`/`.stp`)
file offline, converts source length units to millimetres, traverses assembly graphs, and
reports topology counts and bounding boxes in three coordinate frames:

- `model_bounds_mm`: raw model axes in millimetres after assembly transforms.
- `footprint_3d_bounds_mm`: KiCad footprint 3D frame (X right, Y up, Z above PCB) after
  applying optional `offset`, `scale`, and `rotate` in KiCad's verified order
  `translate(offset) * rotate_z(-rotate.z) * rotate_y(-rotate.y) * rotate_x(-rotate.x) *
  scale`.
- `footprint_2d_bounds_mm`: KiCad footprint-local 2D frame (X right, Y down), derived via
  `y_2d = -y_3d`.

Each bounds object contains `min`, `max`, `size`, and `center`. Curves and surfaces that
cannot be bounded analytically set `exact: false` and list specific entries in
`approximation_reasons`.

Parameter schemas for `set_footprint_models` (`rotate`), `create_footprint`
(`model.rotate`), and `set_placed_footprint_models` (`model.rotation_degrees`) now
clarify that values are stored in the `.kicad_mod` / API sign convention, opposite to the
sign shown and edited in KiCad's 3D model dialog. No parameter names, types, or runtime
behavior changed for those tools.
