### `check_schematic_page_fit` bounds the localized sheet file prefix (patch release)

When a hierarchical sheet's `Sheetfile` (or KiCad 6 `Sheet file`) property has
`(show_name no)`, KiCad draws the `File: ` prefix in the language of its user interface,
which the sheet does not record. `check_schematic_page_fit` used to assume the English
`File: ` prefix, so it could report `fits: true` for a sheet that overflows the frame or
enters the title block in another language (such as German `Datei: ` or Finnish
`Tiedosto: `).

`check_schematic_page_fit` now bounds the translated prefix using an envelope covering all
45 KiCad 10.0.9 locales (0 to 12 em travel, 0 to 5/21 em left bearing, up to 24/21 em
above baseline and 12/21 em below):

- Normal parent sheets whose envelope stays clear of the frame and title block still
  return `fits: true` and `coverage_complete: true`.
- When the envelope crosses the inner frame or enters the title block, the sheet is
  reported in `unmeasured` with reason `sheet_file_prefix_not_measured`. `fits` changes
  from `true` to `null` (or stays `false` if another item fails).
- A finding on the sheet file field itself (`fits: false`) is reported only when the
  filename ink assured regardless of translation already crosses the frame or enters the
  title block; in that case `sheet_file_prefix_not_measured` is also listed in
  `unmeasured`.
- An empty filename value with `(show_name no)` still draws the localized prefix in KiCad
  and is now checked against the prefix envelope.
- When `(show_name yes)` is set, KiCad renders `Sheetfile: <value>` verbatim in every
  language (including for legacy KiCad 6 `Sheet file`), so `check_schematic_page_fit`
  measures it exactly.

The envelope and the exact bounds follow the project's `default_line_thickness` and
`overbar_offset_ratio`.

`preview_block_order` keeps accepting sheets with hierarchical subsheets and now reserves
the outer 12 em prefix envelope around a visible `Sheetfile` (or `Sheet file`) field when
`(show_name no)`.

To get an exact verdict from `check_schematic_page_fit` for a sheet near the frame or
title block, move the sheet file field away from the edge, hide it, or set
`(show_name yes)`.

Prefix bounds were observed on KiCad 10.0.9 across its 45 installed locales; other KiCad
versions and custom translations outside the 12 em envelope are not observed.

Arguments and response keys are unchanged.
