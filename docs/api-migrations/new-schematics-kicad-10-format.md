### New schematics are written in KiCad 10's format, `20260306` (patch release)

`create_project`, `create_schematic` and `add_hierarchical_sheet` wrote a new sheet
in format `20250610`, a number from KiCad 10's development. The KiCad 10 releases
write `20260306`, so KiCad said the file came from an older version and would be
converted when saved. New sheets now state `20260306`.

- **Moving parts with variants:** KiCad reads a variant's `in_bom` inverted below
  `20260306`. `move_schematic_objects_between_sheets` therefore refused, as
  `plan_blocked`, to move a part excluded from a variant's BOM from a sheet KiCad had
  saved into a new child sheet. It now moves it.
- **De Morgan symbols from older libraries:** in a sheet of format `20250827` or
  later, KiCad takes a symbol's second body only from `(body_styles …)`. Libraries
  saved by KiCad 9 and older do not have it, and KiCad 10.0.6 and later drop an
  undeclared body when they save the sheet. The tools that embed a library symbol now
  write `(body_styles demorgan)` for such a symbol, as KiCad does, and so do
  `move_schematic_objects_between_sheets` and `apply_schematic_split` for one from a
  sheet of an older format. This also covers sheets KiCad 10 has saved, where the
  second body was lost before. Sheets of an older format do not get it: KiCad infers
  the body there, and KiCad 9 cannot read the token.
- **A copy embedded without it** stays as it is, and KiCad reads one body in it. Moving
  the same symbol from an older sheet into a sheet with such a copy is refused, as two
  different definitions are. `update_symbols_from_library` on that sheet first settles
  it.
- **Existing sheets** keep the format they have until KiCad saves them.

No other call needs to change.
