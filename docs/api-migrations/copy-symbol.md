### Add `copy_symbol` (minor release)

`copy_symbol` (toolset `library_maintenance`) copies a library symbol, drawing, units
and pins included, into a `.kicad_sym` library under a new name, as KiCad's symbol
editor Save As does (#835), by default without flattening. The source is `lib_id`,
resolved through the symbol library tables as `get_symbol_info` resolves it (optional
`project_dir`), or `library_path` plus `symbol_name`; the target is
`target_library_path` and `name`. These field arguments of `set_symbol_properties` are
applied to the copy after it is made: `reference_prefix`, `value`, `footprint`,
`datasheet`, `description`, `keywords`, `fp_filters` and `fields`. So an explicit `value`
wins over a Value that follows the name. Its other arguments, such as `field_placements`
and `field_order`, are not taken.

The copy's unit blocks take the new name, and its Value too when the source's Value is
its name. A derived source keeps its parent within one library; into another library
its parent chain is copied along under the parents' own names. With `flatten: true`,
a derived source is written as one root symbol, as Save As with Flatten writes it:
the root's drawing, with the fields, keywords and footprint filters the chain sets
(`LIB_SYMBOL::Flatten`). Its attributes are those of the source's parent, which are the
defaults (nothing excluded) when that parent is itself derived. Its Value is the one the
chain sets, renamed only when the source's Value is its name. A mandatory field named
in another case, such as `value`, is read as KiCad reads it and written under its
canonical name. A derived symbol in the chain with embedded files or other clauses of
its own, a custom field at a position KiCad's coordinates cannot hold, a symbol with one
mandatory field twice, and a root without KiCad 10's five mandatory fields, are refused
for flattening (`plan_blocked`).

Refused before anything is written: a name the target already has, for the copy or a
parent; a source library of another format version (`plan_blocked`); a source symbol or
parent the library defines twice (`ambiguous_target`); a parent chain that loops, names a
symbol the library lacks or has an `(extends …)` without exactly one parent name, also for
a copy within one library, a library with anything after its root, and one whose header
KiCad does not read: its first item not `(version N)` with one number, or a version stated
twice (`malformed_file`); a source selector that is not a string, a path that does not end
in `.kicad_sym` and a source that is not a regular file (`invalid_argument`); and a target
that is not a regular file or is given as a symbolic link (`invalid_write_target`). None
of these refusals is captured as an issue report. The answer is the copy as
`get_symbol_info` reports it (a derived copy's pins and drawing are its root's), with the
source and target paths, `created_library`, its `parent`, the `copied_parents`, whether it
was `flattened`, and the field `changes`.
