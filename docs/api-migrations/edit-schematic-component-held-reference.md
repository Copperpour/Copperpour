### `edit_schematic_component` refuses designators already in use (minor release)

Issue #2089. `edit_schematic_component` now checks a numbered `new_reference` before
writing against the designators already held on this sheet and on every other sheet of
each project that places it, matching `add_schematic_component`:

- If another symbol holds the designator, the call returns `invalid_argument` with
  `error.field` `"new_reference"`, names up to three holders (library symbol, unit,
  value, position and file), and writes nothing, including any other edits in the call.
  Distinct units of one multi-unit part may still share a designator when library symbol
  and value match in the state the call would leave, so a unit with a different value can
  join when the same call sets the part's value. Unnumbered designators such as `R?` are
  not checked.
- On a shared sheet where a project has no instance record for a symbol yet, KiCad shows
  the designator the symbol already carries, and the check now counts that on both sides.
  `add_schematic_component`, `batch_place_components` and `apply_template` share this
  check, so they now also refuse a designator held that way as `invalid_argument` on the
  argument they already name.
- If the sheet's owning project cannot be determined (a project in the folder or above
  exists but does not place the sheet, projects in different folders place it, or a
  candidate project's hierarchy cannot be read completely while renaming on a child
  sheet), a rename to a numbered designator now returns `conflict` before writing. This
  `conflict` is new for `edit_schematic_component`. Before this change, those renames
  were written without any check. They are refused now because it cannot be told which
  other sheets share the sheet's designators, so the check cannot be made;
  `add_schematic_component` already refuses the same way. A rename on a schematic with no
  project file at all still works and is checked against itself; an edit without
  `new_reference`, or with `new_reference` equal to the current name, does not run the
  check.
- A numbered rename now commits only if the sheet is unchanged since the call read it,
  returning `conflict` without writing if another call saved the sheet in between, while
  edits that do not rename still merge with independent changes as before.
- On a project's top-level sheet, if another sheet's file cannot be read during the
  check, the rename still succeeds and the reply lists that file in
  `other_sheets_unreadable`. If the check cannot read the designators of this sheet's own
  symbols, the call returns `plan_blocked` and writes nothing.

Callers that rename a component must pass a free designator (or another unit of the same
multi-unit part with its value). To swap two designators, move one to a free designator
first, then rename the other, then move the first into place. On `conflict` from a
concurrent save, retry. On `conflict` from ownership, fix ownership and retry: if no
candidate project places the sheet, link it from the owning root schematic with
`add_hierarchical_sheet` or move it outside unrelated projects if it is standalone; if a
candidate project's sheet hierarchy cannot be read completely, restore the saved sheet
files; if projects in different folders place it, give one project its own copy of the
sheet.
