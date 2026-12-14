# Disabled project symbol library fixture

`sym-lib-table` is a project symbol library table that KiCad 10.0.8 (Linux,
`10.0.8~ubuntu26.04.1`) saved from its own dialog. The test
`a_kicad_saved_disabled_row_is_not_used` in
`crates/copperpour-tools-library/src/tools/library/lib_table_tests.rs` reads it.

The project started with an empty schematic and a table with two enabled rows, `Device` and
`Connector`, both pointing at the stock `${KICAD10_SYMBOL_DIR}` files. In the schematic
editor:

1. Preferences > Manage Symbol Libraries..., tab "Project Specific Libraries".
2. One click on `Device`'s Enable checkbox: `GRID_TRICKS::onGridCellLeftClick` toggles the
   cell (`common/grid_tricks.cpp`), and the row's `SetDisabled` follows
   (`LIB_TABLE_GRID_DATA_MODEL::SetValue`, `common/libraries/lib_table_grid_data_model.cpp`).
3. OK: `PANEL_SYM_LIB_TABLE::TransferDataFromWindow`
   (`eeschema/dialogs/panel_sym_lib_table.cpp`) saves the changed project table, and
   `LIBRARY_TABLE::Format` (`common/libraries/library_table.cpp`) writes `(disabled)`.

KiCad rewrote both rows: a space between the fields, and `(disabled)` after `descr` on
`Device` only. The library files themselves were not installed; the table keeps the URIs as
written.
