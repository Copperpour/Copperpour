# Schematic tables fixture

`schematic_tables_kicad10.kicad_sch` is `component_fields_kicad10.kicad_sch`
(`R1`, and `U1`, an LM358 in three units) with seven tables added, so
`add_schematic_table`, `list_schematic_tables` and `edit_schematic_table`
(#1046) can be checked against what KiCad writes.

## Provenance

The first three tables were written by hand, one line each, and the other four
by `add_schematic_table`'s writer, all before the first symbol. The sheet was
then parsed and force-resaved by KiCad 10.0.8:

```text
kicad-cli sch upgrade --force schematic_tables_kicad10.kicad_sch
```

What is committed is that Eeschema serialization, `(version 20260306)`. KiCad
kept every table and cell uuid, wrote each table in `saveTable`'s order with
the table's `(uuid …)` before its `(cells …)`, and recorded the symbols'
instances under an empty project name, as it does for a sheet with no project
beside it. It left the writer's four tables byte for
byte: the resave changed only the three hand-written lines and the project
name.

## Tables

| uuid ends | Table | Role |
|---|---|---|
| `…00001` | 2 columns (25.4, 38.1 mm) at `(25.4, 25.4)`, rows 5.08, 5.08, 5.08 and 7.62 mm | the cross-reference table |
| `…00002` | 2 × 2, its first row one cell of `(span 2 1)` over a `(span 0 0)` cell | merged cells, as KiCad's merge leaves them |
| `…00003` | 1 × 1, its cell at 90° | a rotated table |
| `…00004` | 3 × 3 at `(25.4, 63.5)`, every line drawn | the writer's default table, `${R1:VALUE}` and `${U1B:VALUE}` typed |
| `…00005` | 1 × 1, a 7.62 mm row, border and column lines only | the writer's lines, one of each pair drawn |
| `…00006` | 1 × 1, header and row lines only | the other one of each pair |
| `…00007` | 1 × 1, no lines | no `(stroke …)` written |

The writer's cell uuids end in the table's number, the row, the column and
`00`.

The first table's rows, header row in bold, its row separators off and its
column separators dashed at 0.1524 mm:

| Row | Column 1 | Column 2 |
|---|---|---|
| 0 | `Part` | `Value` |
| 1 | `R1` | `${/a73252f6-…/8b9b7750-…:VALUE}`, `R1`'s value in KIID form |
| 2 | `U1B` | `${/a73252f6-…/37dfbfbc-…:VALUE}`, `U1` unit 2's value in KIID form |
| 3 | `Typed` | `${R1:VALUE}`, the same as typed |

## KiCad's own answer

KiCad 10.0.9 resolves both forms in the cells:

```text
kicad-cli sch export svg --output svg schematic_tables_kicad10.kicad_sch
```

The plot draws the first table's second column as `Value`, `10k`, `LM358` and
`10k`: the KIID paths `/<root uuid>/<symbol uuid>` name `R1` and `U1B`. The KIID
cells were typed, not stored through KiCad's table dialog, and KiCad finds a KIID
cross-reference's symbol by its last uuid, so the plot does not test the path's
sheet prefix; that form follows `SCHEMATIC::ConvertRefsToKIIDs`.
