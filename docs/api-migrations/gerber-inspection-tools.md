### New tools `get_gerber_info`, `compare_gerbers`, and `render_gerber_png` (minor release)

Issue #1894. The `manufacturing` toolset adds three read-only tools wrapping KiCad 11's
`kicad-cli gerber` subcommands. All three run with `--strict` and write any temporary PNG
outputs inside a temporary directory removed before returning. They are listed in
`call_tool`'s read-only allowlist.

- `get_gerber_info` accepts `file` and optional `units` (`mm`, `inch`, `mils`, default
  `mm`). It returns `file`, `filename`, `type`, `units`, `area_units`, `item_count`,
  `aperture_count`, `is_empty` (`item_count == 0`), `bounding_box`, `copper_area`, and
  `kicad_version`. KiCad emits `"units": "in"` when `units: "inch"` is requested;
  `area_units` reports `in^2`. `bounding_box` is in KiCad's Y-down board frame: Y is the
  file's own Y negated, and `origin_x`/`origin_y` is the top-left corner.
- `compare_gerbers` accepts `reference_file`, `comparison_file`, optional
  `align_bounding_boxes` (default `false`, passing `--no-align` so bounding-box shifts
  are caught), `tolerance_nm` (0–2147483647, default `0`), `include_diff_image` (default
  `false`), `dpi` (10–1200, default `300`), `antialias` (default `true`), and
  `transparent` (default `false`). It computes `has_differences` and `identical` from
  added and removed area directly, because KiCad 11 reports `total_diff_percent: 0.0` and
  `within_threshold: true` when the reference file has zero area. When
  `include_diff_image` is true, it returns `diff_image` with actual PNG dimensions and an
  inline `image/png` content block. The diff metrics and the diff PNG are produced by two
  separate reads of the input files.
- `render_gerber_png` accepts `file`, optional `dpi` (10–1200, default `300`),
  `width_px` (1–4096), `height_px` (1–4096), `antialias` (default `true`), `transparent`
  (default `false`), `#RRGGBB` `foreground` and `background` colors (`background` cannot
  be combined with `transparent: true`), and an optional `viewport` (`units`, `origin_x`,
  `origin_y`, positive `width` and `height`). `viewport` uses the same Y-down frame as
  `bounding_box`, so that box can be passed as is when `units` match; the tool converts
  it to KiCad's Y-up `--origin-y`. It returns `file`, `width_px`, `height_px`,
  `png_bytes`, `dpi` (when neither `width_px` nor `height_px` is given), optional
  `requested_width_px`, `requested_height_px`, `antialias`, `transparent`, optional
  `foreground`, `background`, `viewport`, `kicad_version`, and an inline `image/png`
  content block. Pixel dimensions come from the rendered PNG header.

#### Refusals and recovery

- `unsupported_capability` (all three tools): `kicad_cli` reports a version older than
  KiCad 11 (or an unparseable/empty version). Install KiCad 11 or point `kicad_cli` to a
  KiCad 11 binary and retry.
- `plan_blocked` (all three tools): `kicad_cli` was not found (install KiCad 11 or set
  `kicad_cli`), an input file cannot be read due to permissions (grant read access or use
  a readable copy), `compare_gerbers` with `include_diff_image: true` was given two files
  without any copper area (retry with `include_diff_image: false`), or
  `render_gerber_png` was given a valid file with 0 draw items (inspect with
  `get_gerber_info` or check the plotted layer).
- `file_not_found` (all three tools): an input file does not exist. Verify the path and
  retry.
- `invalid_argument` (all three tools): malformed or out-of-range arguments (for example,
  non-regular input path, invalid hex color, `transparent: true` with `background`,
  non-positive viewport size, or out-of-range DPI/pixels). Fix the named field and retry.
- `malformed_file` (all three tools): KiCad `--strict` could not load the input file
  (including `render_gerber_png` exit 2 `"no draw items"` disambiguated via
  `gerber info --strict`). `compare_gerbers` probes each input the same way, because KiCad
  does not say which one failed: `path` names the malformed file, or the reference file
  when both are, and the message then names the other too. Inspect or re-export the file
  from KiCad and retry.

KiCad 11 does not detect a Gerber file cut off before its `M02*` end marker, even with
`--strict`: the tools return metrics and images for the part that is there.

Existing `manufacturing` tools are unchanged.
