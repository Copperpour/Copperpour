### `check_schematic_page_fit` follows the project's label ratios (minor release)

The check now places labels and sheet pins with the project's `text_offset_ratio` and
`label_size_ratio`, including projects saved before KiCad split the two settings.
Previously, a ratio other than KiCad's default (0.15 and 0.375) reported the affected
labels as `project_label_ratios_not_measured`, so `fits` stayed `null` for a sheet with
no known conflict. A ratio outside 0 to 2 counts as the default, as in KiCad.

If this was the only gap, `fits` changes from `null` to `true` or `false`. Check
`findings` for labels that cross the frame or enter the title block. The check no longer
returns `project_label_ratios_not_measured`; the arguments and response keys are
unchanged.
