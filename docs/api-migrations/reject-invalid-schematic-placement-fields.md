### Schematic placement refuses invalid `fields` entries (patch release)

`add_schematic_component` and `batch_place_components` refuse a placement with
`invalid_argument` if `fields` contains `Reference`, `Value`, `Footprint` or
`DNP` in any case (KiCad reads `value` as the Value field), or a non-string
value.
Previously a reserved property could be written or a non-string value silently dropped.
Use the placement's `reference`, `value` and `footprint` arguments and send
other field values as strings (for example, `"MPN": "12345"`). To set DNP on a
placed symbol, use the `dnp` argument to `edit_schematic_component`.

A string-valued `Datasheet` or `Description` in `fields` still overrides the
library default. In any other case, such as `datasheet`, it now replaces that
field. Before, it was saved as a second property that KiCad also reads as the
field.

In a batch, valid siblings can still be saved. In a partial result, `failures`
lists the refused entries; correct and retry only those. If every entry is
refused as an invalid argument, `batch_place_components` now returns
`invalid_argument` with `error.field` set to `components`, and still lists each
entry in `failures`. Before, a batch refused entirely for an existing reason,
such as a rotation that is not a multiple of 90° or a numbered reference already
held, had no top-level `error.kind` and was classified as a handler error.
