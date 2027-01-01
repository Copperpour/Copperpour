### `annotate_schematic` stops splitting multi-unit parts in file scope (patch release)

In default `"file"` scope, `annotate_schematic` used to give an unnumbered unit of an
already numbered multi-unit part a new designator (such as `U2` beside `U1`), turning one
physical part into two. In both scopes, it also skipped a numbered part whose units had
different library items or values (such as `U1` with unit 1 `ECC82` and unit 2 `ECC83`),
giving a loose unit that the part lacks a new number. When file scope wrote nothing
because every unnumbered symbol was unresolved, its summary message also said `"no
designator needed a number"` instead of `"no designator could be numbered"`.

Now `"file"` scope runs the incomplete-package check too, using numbered placements from
the project's other sheets as well. In both scopes, the units a numbered part lacks are
decided from all its units of that library item regardless of value, and a loose unit is
matched against each of those values. An unnumbered unit that an incomplete numbered part
lacks is left unnumbered, listed under `unresolved`, and returns outcome `partial`. Other
symbols in the same call are still numbered, and the no-write message now matches
`"hierarchy"` scope.

As a consequence, a complete new set of unnumbered units (such as A, B, and C all `U?`)
placed beside an incomplete numbered part is now also reported as `unresolved` in `"file"`
scope, matching `"hierarchy"` scope, because one of those units could be the missing unit.
Beside complete parts, a new set is numbered as before.

Arguments, defaults, response keys, and `resolve_duplicates` are unchanged, and
`"hierarchy"` scope results are unchanged except for incomplete numbered parts whose units
differ in library item or value. To resolve an `unresolved` unit, assign its designator
explicitly (for example with `edit_schematic_component`, setting `reference` to `U?` and
`new_reference` to `U1` when it is the only `U?` on the sheet) or run Annotate in KiCad.
