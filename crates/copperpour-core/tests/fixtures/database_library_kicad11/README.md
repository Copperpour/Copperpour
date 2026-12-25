# SQLite database library fixture, checked with KiCad 10 and 11 (issue #139)

This fixture holds a SQLite database library (`Parts`) backed by a hidden symbol library
(`Base`), plus a schematic (`placed.kicad_sch`) with all four rows placed.

## Files

- `Base.kicad_sym`: `TestPoint` from KiCad 10.0.8's stock `Connector` library,
  `LD1086DTTR` and `LD1086DT33TR` (extending `LD1086DTTR`) from `Regulator_Linear`, and
  `TSV991AILT` from `Amplifier_Operational` (an op-amp whose power pins are a second
  unit, one of the two smallest multi-unit symbols there), chosen as the smallest stock
  symbols of their form and resaved by `kicad-cli sym upgrade --force` (KiCad
  11.0.0-rc1).
- `parts.sql`: creates `parts.sqlite`, which `parts.kicad_dbl` names; the test runs it.
- `parts.kicad_dbl`: database library definition, committed with `{SQLite3 ODBC Driver}`.
- `sym-lib-table`: lists `Base` as hidden and `Parts` as the database library.
- `placed.kicad_sch`: embeds all four rows, placed by their database `lib_id` with
  Copperpour's own tools (`add_schematic_component` for `TP-001`,
  `batch_place_components` for the rest), then resaved by `kicad-cli sch upgrade --force`
  (KiCad 11.0.0-rc1). No script fills in values, and no hand edits were made.

| Row | Coverage |
|---|---|
| `TP-001` | Two footprints; keywords; two filters added to the footprints (space kept as `{space}`); a non-yes/no exclude cell (`maybe`) and a NULL one, both leaving the symbol's own setting |
| `TP:002` | Key character replaced by KiCad (shown as `TP_002`); NULL field; NULL keywords removing the symbol's own; excluded from BOM, board, and simulation |
| `33` | Derived symbol; table name with `/` dropped (`Voltage/Regulators` shown as `VoltageRegulators`); empty footprint keeping the symbol's own; NULL keywords taken from the parent, not the derived symbol; exclude cell ignored because a derived symbol takes that setting from its parent |
| `TSV991` | Table `OpAmps`; multi-unit op-amp whose power pins are unit 2; both units placed as `U2` sharing one embedded symbol |

Every row has a filters value: with `TSV991`'s `Filters` cell empty instead of `SOT?23*`,
both KiCad versions report `lib_symbol_mismatch` for `U2` (once per unit) because KiCad
keeps an empty entry in its filter list that a saved schematic cannot hold.

## Provenance and check

`kicad-cli sch erc --severity-all` was run with SQLite ODBC driver 0.99991 (driver given
by file path) on the file as placed with both KiCad 10.0.9 and KiCad 11.0.0-rc1, and
again with KiCad 11.0.0-rc1 after its resave (KiCad 10 cannot open files KiCad 11 saved).
All runs report no `lib_symbol_mismatch` and no `lib_symbol_issues`. The netlists of both
versions, exported from the file as placed, list the same parts with the rows' values,
footprints, and fields, library `Parts`, and the five pins of `U2`; `TP2` is in neither
because its row excludes it from the board.

Checked on the three-row fixture of part 1 (whose symbols are unchanged here), both
versions report `lib_symbol_mismatch` when any one of these is changed in the embedded
symbols: rating `62.5` to `62.50`; diameter `0.5` to `0.50`; keywords of `TP-001`;
description of `TP_002`; filters of `TP-001`; or the parent's keywords in `33` replaced by
the derived symbol's own. For `1234567` in a floating-point column, KiCad 10.0.9 accepts
only `1.23457E+06` and KiCad 11.0.0-rc1 only `1234567`; the fixture's values read the same
in both.

That ERC does not compare exclude-from settings or whether a field or its name is shown;
those follow KiCad 10.0.8's source (`SCH_IO_DATABASE::loadSymbolFromRow`,
`LIB_SYMBOL::Flatten`).

## sha256

```text
80b6d330edc80be90b47d80ffff6f3d1cd5fe9c48fb9ecc7368617a7a18eb18b  Base.kicad_sym
5dcee10edfcf153c169185ba7524a9c4d4b5b5caaa3a535774031dc6b90d1634  parts.kicad_dbl
c8d2b7e1105fe09a1458023ceb7dd2b785ea33a2c9f1c291368cd636f3490205  parts.sql
fc7ca0fe19a466b245a8bd1557022da69d3aac4f22a5989ebd33c8a7f627a528  placed.kicad_sch
486ae0e1a27afe6ad3545a9050577c19fba84e4db7098078563ebb76e382d8c0  sym-lib-table
```
