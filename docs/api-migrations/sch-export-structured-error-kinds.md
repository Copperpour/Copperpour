### Schematic PNG rendering and visual baselines return structured errors (minor release)

- `render_schematic_png`, `set_visual_baseline`, and `compare_visual_baseline`
  return `plan_blocked` when KiCad exports the SVG but Copperpour cannot
  rasterize it. `error.operation` names the tool, and `error.reasons` gives
  the schematic path and full rasterizer diagnostic. The requested PNG and
  any stored baseline files stay unchanged. KiCad CLI invocation errors
  keep their existing behavior.
- `compare_visual_baseline` returns `malformed_file` when the stored metadata
  is invalid JSON or does not contain an integer `width_px` in `1..=4096`.
  `error.path` names the metadata file and `error.reason` explains why it
  cannot be used. Call `set_visual_baseline` to replace the baseline.
- `compare_visual_baseline` returns `malformed_file` if the stored PNG cannot
  be decoded. `error.path` names the PNG and `error.reason` contains the
  decoder diagnostic. Use `set_visual_baseline` to replace it.

Decode the MCP error text as JSON, branch on `error.kind`, and use `message`
for display. Comparison does not rewrite the stored PNG or metadata. Successful
results and the `no_baseline` response are unchanged.
