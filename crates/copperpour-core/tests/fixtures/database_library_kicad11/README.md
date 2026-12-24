# SQLite database library fixture, checked with KiCad 10 and 11 (issue #139)

This fixture holds a SQLite database library (`Parts`) backed by a hidden symbol library
(`Base`), plus a schematic (`placed.kicad_sch`) with all three rows placed.

## Files

- `Base.kicad_sym`: `TestPoint` from KiCad 10.0.8's stock `Connector` library, and
  `LD1086DTTR` and `LD1086DT33TR` (extending `LD1086DTTR`) from `Regulator_Linear`,
  chosen as the smallest stock symbols of their form and resaved by
  `kicad-cli sym upgrade --force` (KiCad 11.0.0-rc1).
- `parts.sql`: creates `parts.sqlite`, which `parts.kicad_dbl` names; the test runs it.
- `parts.kicad_dbl`: database library definition, committed with `{SQLite3 ODBC Driver}`.
- `sym-lib-table`: lists `Base` as hidden and `Parts` as the database library.
- `placed.kicad_sch`: embeds the three rows, placed from `Base` by Copperpour's placement
  tool, populated with each row's values by a script, then resaved by
  `kicad-cli sch upgrade --force` (KiCad 11.0.0-rc1). No hand edits.

| Row | Coverage |
|---|---|
| `TP-001` | Two footprints; keywords; two filters added to the footprints (space kept as `{space}`); a non-yes/no exclude cell (`maybe`) and a NULL one, both leaving the symbol's own setting |
| `TP:002` | Key character replaced by KiCad (shown as `TP_002`); NULL field; NULL keywords removing the symbol's own; excluded from BOM, board, and simulation |
| `33` | Derived symbol; table name with `/` dropped (`Voltage/Regulators` shown as `VoltageRegulators`); empty footprint keeping the symbol's own; NULL keywords taken from the parent, not the derived symbol; exclude cell ignored because a derived symbol takes that setting from its parent |

Every row has a filters value: for an empty one KiCad keeps an empty entry in its list,
which a saved schematic cannot hold, causing ERC to report a mismatch.

## Provenance and check

`kicad-cli sch erc --severity-all` was run with SQLite ODBC driver 0.99991 (driver given
by file path). KiCad 11.0.0-rc1 was run on the files as built and again after its resave;
KiCad 10.0.9 was run on the files as built, since it cannot open files KiCad 11 saved.
Both report no `lib_symbol_mismatch` and no `lib_symbol_issues`.

Both versions report `lib_symbol_mismatch` when any one of these is changed in the
embedded symbols: rating `62.5` to `62.50`; diameter `0.5` to `0.50`; keywords of `TP-001`;
description of `TP_002`; filters of `TP-001`; or the parent's keywords in `33` replaced by
the derived symbol's own. For `1234567` in a floating-point column, KiCad 10.0.9 accepts
only `1.23457E+06` and KiCad 11.0.0-rc1 only `1234567`; the fixture's values read the same
in both.

That ERC does not compare exclude-from attributes or whether a field's name is shown;
those follow KiCad 10.0.8's source (`SCH_IO_DATABASE::loadSymbolFromRow`,
`LIB_SYMBOL::Flatten`).

## sha256

```text
4cc8f570f68ddbf8fe17dca3ef3fc3d25b1dd76b0ffb04b6ef77f6a94029f661  Base.kicad_sym
a87c1471955d35eb0b0774df88611444f73759d85f25b9105392efbf6f1f386f  parts.kicad_dbl
2635e0390b1b3039a0944368eda8f61c9f277967b75b61837bbeb1caa2b00b6d  parts.sql
54cd1d1326eb71b6d7de391d29caf5df4b39e8b2ccde4850468f573d07572188  placed.kicad_sch
486ae0e1a27afe6ad3545a9050577c19fba84e4db7098078563ebb76e382d8c0  sym-lib-table
```
