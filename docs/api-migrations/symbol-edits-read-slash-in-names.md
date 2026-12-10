### `create_symbol`, `rename_symbol` and the save order read `{slash}` in symbol names as `/` (patch release)

KiCad reads `{slash}` as `/` in a library symbol's name, so `D{slash}1` and `D/1` name one
symbol.

- `create_symbol` refuses a name the library already has in the other spelling
  (`invalid_argument`, field `name`), and the refusal names the spelling the library
  stores, as `delete_symbol` takes it. Before, it appended a second symbol of that name.
- `rename_symbol` changes the Value when it equals the old name as KiCad reads it, as
  KiCad's symbol editor does. Of a symbol stored as `D{slash}1`, a Value `D/1` now follows
  the rename and a Value `D{slash}1` is now kept. When the Value changes, the answer's
  `value.previous` is its text before the rename.
- Symbols of one inheritance depth sort by their name as KiCad reads it: a `B{slash}1`
  sorts as `B/1`, before `B0`. This decides where `derive_symbol` and `copy_symbol`
  insert a new symbol, and whether `rename_symbol` finds the library in KiCad's order,
  moves the renamed symbol and answers with `moved`. `rename_symbol` also counts a
  parent named in the other spelling towards the depth, as `derive_symbol` already
  does.
