### `check_schematic_page_fit` checks every placement of a reused sheet (minor release)

`check_schematic_page_fit` now measures each symbol with the Reference and unit that
KiCad shows in every placement of the sheet. Before, a symbol on a reused sheet, or one
that kept a record from another project, was listed in `unmeasured` as
`per_instance_reference_not_measured` or `per_instance_unit_not_measured`, and `fits`
stayed `null` unless something else made it `false`.

As in KiCad, the instance record for the sheet's own path decides, whatever project name
it is under, and a record for a path the sheet is not placed at is ignored. The saved
Reference and unit are used only when there is no such record and every other record
agrees with them.

If this was the only gap, `fits` changes from `null` to `true` or `false`. A finding can
come from a placement other than the one whose Reference is saved in the sheet: `R7` may
fit where `R18` does not. `bounds` and `frame_overflow_mm` cover all placements.

The two reasons remain when the records don't tell what a placement shows: its record is
missing, has no Reference or unit, or disagrees with another record for the same path.
`repair_instance_metadata` adds a missing record and drops one of a project that no longer
exists. For an empty Reference, enter one in KiCad with that placement open.

`preview_block_order` still refuses a symbol whose Reference or unit differs between
placements, but no longer because of a record for a path the sheet is not placed at.

Arguments and response keys are unchanged.
