### `get_editor_selection` and `mutate_editor_selection` read barcodes, reference images, reference points and tables (patch release)

Both tools answered `unsupported_capability` when the PCB selection held a barcode, a
reference image, a reference point, a table or a table cell, even beside items they could
read. `mutate_editor_selection` could answer so after KiCad had already changed the
selection. They now report these items with new `object_type` values: `pcb_barcode`,
`pcb_reference_image`, `pcb_reference_point`, `pcb_table` and `pcb_table_cell`.

An item type Copperpour cannot read still fails the whole call. Callers need no change.
