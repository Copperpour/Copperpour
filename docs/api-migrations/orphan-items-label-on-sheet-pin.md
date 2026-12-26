### `find_orphan_items` no longer lists a label on a sheet pin as floating (patch release)

Issue #1958. `find_orphan_items` listed every label drawn directly on a hierarchical sheet
pin, with no wire between them, as a `floating_label`. KiCad joins the two, so the label
is connected, and deleting it cuts the net into the sheet. Such a label is no longer
listed, and it no longer counts in `orphan_count` or in the `floating_label` term of
`compare_schematic_layout`.

Arguments and response keys are unchanged. If you deleted labels that this tool listed,
run ERC: a sheet pin that lost its label is reported as `pin_not_connected`.
