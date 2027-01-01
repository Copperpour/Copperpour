### `annotate_schematic` recovers a prefix for letterless references (patch release)

`annotate_schematic` used to number a symbol with no letter when its instance record had
an empty Reference (`(reference "")`), a bare `?`, or a bare-number duplicate renumbered
with `resolve_duplicates`, writing a bare number such as `1`.

Now a designator to be numbered with no letter takes its prefix from the first source
that has one: the symbol's Reference property, its other instance records, or the
Reference of its embedded library symbol. If none has a letter, the symbol is not
numbered, it is listed under `unresolved` with a reason, and the outcome is `partial`.
When no record shows the designator in the Reference property, the property takes the
number given to the empty record so both places agree.

Arguments, response keys, and designators that already have a letter are unchanged. A
bare number already saved by an earlier release still counts as numbered, so fix it in
KiCad by giving the symbol a designator with a letter.
