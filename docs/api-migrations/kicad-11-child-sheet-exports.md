### Child-sheet exports and renders on KiCad 11 (minor release)

KiCad 11's `kicad-cli` refuses a schematic that is a sheet of a larger project. On KiCad
10 nothing changes: no tool takes this path unless `kicad-cli` refused the sheet.

- `export_schematic_svg`, `export_schematic_pdf`, `render_schematic_png`,
  `get_schematic_view`, `set_visual_baseline`, `compare_visual_baseline` and
  `snapshot_project` plot a refused sheet from its project's root, as does the schematic
  viewer. SVG and PDF hold the sheet and the sheets below it (PDF with
  `all_sheets: false`: only the sheet's page), with KiCad 10 SVG file names, and use the
  project's references, page number and title block. A sheet placed more than once is
  plotted at its first placement in page order. The response adds `plotted_from_root`
  (`root`, `page`, `other_pages`); the key is absent when `kicad-cli` took the sheet.
- `export_bom`, `generate_netlist` and `export_netlist` return `invalid_argument` naming
  the project's root and write nothing: from the root they cover the whole project.
- Plots return `invalid_argument` when no project places the sheet, its project has
  several top-level sheets, or a needed page number is missing or repeated, and
  `conflict` naming candidate roots when ownership is ambiguous. Previously these failed
  on KiCad 11 with `malformed_file` or `handler_error`; a sheet KiCad cannot load still
  gives `malformed_file` from the tools that did so before.

Pass the root schematic to `export_bom` (with `${SHEETPATH}` in `fields` for one sheet's
parts), `generate_netlist` and `export_netlist`. After upgrading from KiCad 10 to 11,
set child-sheet visual baselines again: the title block and possibly references change.
