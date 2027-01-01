### Sheets shared by projects in one folder can be written (minor release)

Several KiCad projects in one folder can place the same child `.kicad_sch`. Writes to
such a sheet were refused, most with `conflict`, and edits of a symbol recorded for
more than one project with `ambiguous_target`. No argument is needed now:

- `add_schematic_component`, `batch_place_components`, `add_power_symbol`,
  `batch_add_power_symbol` and `apply_template` record each new symbol for every
  project that places the sheet. A reference held in any of them is refused, unless the
  new symbol is another unit of the part holding it. Power symbols are numbered within
  each project.
- The replies of the component and power tools list the projects after the first, by root
  schematic path, in the new `shared_with` as `{ "project", "instance_paths" }`. It is
  absent for a sheet with one owner. With `verbose: true`, `project` and `instance_paths`
  describe the first.
- Tools that edit, move, rotate or mirror a symbol accept records of several projects
  when each one places the sheet. A numbered `new_reference` held in any owning project
  is refused, unless the renamed symbol is another unit of the part holding it.
- `edit_schematic_text`, `delete_schematic_text`, and the shape, table and title block
  tools apply their edit.
- A table's cross-reference is stored in KIID form only when it names the same symbol in
  every project. Any other stays as typed, and each project resolves it for itself.
- Every write to the sheet is refused while KiCad has any owning project's root schematic
  open. Another project of the folder no longer blocks it.
- `repair_instance_metadata` repairs the records of every owning project and reports
  the others in `shared_with`. It used to return `conflict`. It returns
  `invalid_argument` when any of them lists several top-level sheets.
- `add_hierarchical_sheet` and `duplicate_sheet` place the new sheet in every project
  that places its parent, with a page that is free in each, and record the symbols below
  it for all of them. `sheet` names the project its `page` is for in `project`, and lists
  the others in `shared_with` as `{ "project", "page" }`. Both are absent for a parent
  with one owner.
- `edit_sheet` with `new_file` records the symbols below the new file for every project.
  When the old file is still placed, the records of a project that no longer places it
  are removed, except that symlinks and files outside the parent schematic's folder in
  the old file's tree stay unchanged and keep their records. The sheet keeps its pages.
- Without `project_name`, `edit_sheet` and `get_sheet_hierarchy` report the first owning
  project's pages. They used to report `null` for a shared sheet.
- `duplicate_sheet` also records the new paths in the files below the copied sheet, in
  one project too. It used to leave them out, so the next write to such a file returned
  `stale_target`. `patched_symbol_instances` counts them. The files it leaves unchanged
  are listed under [`duplicate_sheet`](../../tool-directory.md#duplicate_sheet).
- `delete_sheet` removes the deleted sheet's paths from the files below it for every
  project. It used to leave them, so the next write to such a file could return
  `stale_target`. When a project lists several top-level sheets, the paths under all of
  them are removed, in one project too. The files and records it leaves alone are listed
  under [`delete_sheet`](../../tool-directory.md#delete_sheet).
- `annotate_schematic` with file scope and `project` now also keeps free the numbers
  on that project's other sheets, when the saved files prove that it places this one.
  Otherwise it keeps free only this file's numbers, and `other_sheets_consulted` is
  empty. Without `project` it is still refused.

A sheet missing one project's records, as KiCad leaves it until that project is opened
and saved, now returns `stale_target` where it returned `conflict`. Run
`repair_instance_metadata`, then retry.

These are still refused for a shared sheet: `renumber_sheet_pages`, which follows one
project's whole tree and is called on each root schematic, moving objects between
sheets, and tools that read one project's hierarchy from it, such as
`rename_schematic_net_label`. Projects in different folders that share a sheet are
refused as before.

A `conflict` returned because a candidate project's sheet hierarchy cannot be read now
names that project's `.kicad_pro` in its message. Restore the project's schematics, then
retry.
