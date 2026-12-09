### `rename_symbol` and `derive_symbol` read `{slash}` in symbol names as `/` (patch release)

KiCad reads `{slash}` as `/` in a library symbol's name and in its `(extends …)`, so
`R{slash}1` and `R/1` name one symbol, and of two such symbols only the later survives
when KiCad loads the library.

- `rename_symbol` and `derive_symbol` refuse a new name that another symbol of the
  library has in the other spelling, and the refusal names the spelling the library
  stores, as selectors such as `symbol_name` take it. Before, they wrote a second
  symbol under that name.
- `rename_symbol` refuses a new name that only respells the symbol's own name, as there
  is nothing to rename. A symbol whose `(extends …)` names the old name in the other
  spelling now extends the new name too. `symbol_name` still takes the name as the
  library writes it.
- `derive_symbol` finds a `parent` written in the other spelling, and writes the new
  symbol's `(extends …)` and the answer's `parent` as the library spells the parent. A
  parent the library lacks is refused with the error field `parent` instead of
  `symbol_name`.
- A symbol to rename, or a parent to derive from, that the library holds in both
  spellings is refused as `ambiguous_target`, as `copy_symbol` already refuses one.
- Where a derived symbol's chain of `(extends …)` names a parent in the other spelling,
  and the library holds that parent once, `get_symbol_info` and `derive_symbol` now
  follow it: the answer has the root's pins and `graphics`, and the `attributes` of an
  immediate parent written that way. `derive_symbol` counts the inheritance depth
  through it to choose where a new symbol goes in KiCad's save order (symbols of one
  depth still sort by their name as written), and finds a loop, a power root, keywords
  and footprint filters through it.
