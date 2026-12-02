# Embedded symbol export metadata fixtures

Except for the legacy sheet below, each sheet is KiCad 10.0.8 output from
`kicad-cli sch upgrade --force`. The
baseline keeps one placed LM358 unit from `../pin_location_mirror_kicad10.kicad_sch`
and labels two of its pins. Every pair uses the same basename, preserves sheet
and symbol UUIDs, and changes one input to the export. A resave can also rewrite
derived pin records in the placed symbol.

KiCad 10.0.6 and 10.0.8 agree on the changes below. The `<nets>` records are
unchanged in every pair. Compare each case with `baseline` unless noted.

| Candidate | Edit | XML difference |
| --- | --- | --- |
| `duplicate-jumper` | Enable duplicate-pin jumper flag | Component flag |
| `jumper-group` | Group pins 4 and 8 in unplaced C | Component jumper groups |
| `unit-name` | Name unplaced unit B `Secondary` | Component unit B name |
| `unit-pin-number` | Renumber unplaced B's pin 7 to 17 | Unit B pin list and `<libparts>` pin |
| `pin-unit-x-order` | Move pin 8 past pin 4 in unplaced C | Unit C pin order |
| `pin-unit-membership` | Move B's embedded records to slot 4 | Component unit count and pin lists |
| `libpart-field` | Add embedded `AuditVendor` | `<libparts>` field |
| `libpart-pin-name` | Rename pin 8 in unplaced C | `<libparts>` pin name |
| `lib-name` | Rename the embedded definition and reference it by `lib_name`, keeping `lib_id` | Component `libsource`, library part identity and libraries |
| `alias-pin-type` | Change the type of pin 8 in `lib-name`'s local definition | `<libparts>` pin type |
| `drawing` | Change an outline stroke | None outside the `<design>` header |
| `pin-text-style` | Change a pin name font size | None outside the `<design>` header |
| `mixed-version-modern` (from `mixed-version-legacy`) | Save in format 20260306 with literal `~` on unplaced pin 2 | `<libparts>` pin name changes from empty to `~` |

The mixed-version pair uses a minimal two-unit symbol with one placed unit.
The legacy sheet was saved in Eeschema 9.0.9 using Save As. The modern sheet
was upgraded in 10.0.8, given a literal `~` in place of the now-empty name,
and resaved with a same-name project file so the saved instance key matches
the legacy sheet. The project file is not needed to compare or export the
frozen fixtures. Both saves contain `(name "~" ...)`, but KiCad reads that
token differently based on the format version.

The KiCad board updater reads jumper settings and ordered, nonempty unit pin
lists from the netlist. The XML also contains library fields and individual pin
attributes; the board netlist reader does not copy those onto footprints.

The served tests compare copies in separate directories. They assert the named
reason and that the tool changed neither input bytes nor directory entries.

## Export-neutral edits

[`secondary-base`](secondary-base/metadata.README.md) is the saved sheet with
two U1 placements. Unit A supplies the default definition; the second
placement uses `LM358_1` and supplies unit B's slot.

### Derived in the tests

The tests copy the parent as `metadata.kicad_sch` and make each listed
replacement exactly once. They verify the SHA-256 against the saved
KiCad 10.0.8 result before comparing the sheets. To reproduce the native
saves, edit a scratch copy with no project file and run
`kicad-cli sch upgrade --force metadata.kicad_sch` on 10.0.8.
For the stack cases, edit the embedded number; KiCad updates the placed
pin cache on resave. The tests reproduce both changed records.

| Case | Committed parent | Exact edit to parent | Exports on 10.0.6 and 10.0.8 | KiCad 10.0.8 save SHA-256 |
| --- | --- | --- | --- | --- |
| `pin-unit-order` | `baseline` | In `LM358_3_1`, `(at -2.54 7.62 270)` → `(at -3.81 7.62 270)` | Same XML, S-expression and BOM as `baseline` | `eec3683ed40da5f50e3939010725acad1d22ae7079ea793374da93b7631b9dc8` |
| `stack-before` | `baseline` | `(number "8"` → `(number "[8,9]"`; placed cache `(pin "8"` → `(pin "[8,9]"` | Unit C and `<libparts>` gain pin 9 in both netlists; same BOM | `ccf02cdcdf83b98393fa58fe2c03327114c82a40e09082a92d44a61aae622972` |
| `stack-after` | `baseline` | `(number "8"` → `(number "[8-9]"`; placed cache `(pin "8"` → `(pin "[8-9]"` | Same XML, S-expression and BOM as `stack-before` | `127dadb05554ddc04e957c44d2ffd55cadd54df4712aa0c3e78ad7c297727eef` |
| `secondary-b` | `secondary-base` | Insert `(unit_name "Audit B")` as the first record in `LM358_1_2_1` | Unit B name changes in both netlists; same BOM | `91be71fbb5ed4749ade7223ca85c0aa3a01e21f565ed8861de94d4e32904ecfd` |
| `secondary-c` | `secondary-base` | Insert `(unit_name "Audit C")` as the first record in `LM358_1_3_1` | Same XML, S-expression and BOM as `secondary-base` | `c4599777e0a07ad8d084a475954dcea3122a3d23486f82dd93c3bbd8bd378f52` |

Use the same input path for both sides and ignore netlist timestamps:

```sh
kicad-cli sch export netlist --format kicadxml -o result.xml metadata.kicad_sch
kicad-cli sch export netlist --format kicadsexpr -o result.net metadata.kicad_sch
kicad-cli sch export bom --fields Reference,Value,Footprint,Datasheet,Description \
  --labels Reference,Value,Footprint,Datasheet,Description --group-by '' \
  -o result.csv metadata.kicad_sch
```

The existing `pin-unit-x-order` case changes unit C pin order. Neither
that case nor `secondary-b` changes raw `<libparts>` pins. The
[separate overlap experiment](https://github.com/dylbertram/copperpour-contrib/tree/c80f62c2a30b8f6d84d3770ec0b65818c953046b/crates/copperpour-core/tests/fixtures/layout_library_kicad10)
reorders those raw records without changing their count.

```text
d2793d46984cfd0d70351f8a7eaea3876279d7b5da31ec3b372f06bf9f43b07d  baseline/metadata.kicad_sch
4f01a8d3326cde8e3fd2e6ff7cb8855a8158920f48333f7c163445c3bd71998c  pin-unit-x-order/metadata.kicad_sch
c32f767e954efe1d272a62fc0dcdd5cd3b3b48dbe1977054ebce268e6683ba31  secondary-base/metadata.kicad_sch
```
