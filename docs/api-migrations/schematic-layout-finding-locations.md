### Schematic layout checks add pin overlaps, hazard locations and UUIDs (minor release)

Four schematic tools now return extra location and identity fields so callers can go
straight from a layout check to the wire, pin or symbol to fix:

- `check_schematic_overlaps` and `check_placement` return a new overlap type,
  `wire_pin_overlap`, when a wire touches a visible pin's lead without reaching its tip
  (so KiCad does not connect it). `a` is the wire (`kind`, `uuid`, `x1`, `y1`, `x2`,
  `y2`), `b` is `{kind: "pin", reference, unit, symbol_uuid, pin_number, tip_x, tip_y}`,
  and `bounds_b` is the lead from tip to body in mm. One entry is returned per wire and
  pin. A wire passing over a pin's tip mid-run without a junction dot is not reported
  (KiCad 10 requires a junction there to connect).
- `compare_schematic_layout` adds `wire_hazard_locations` for the sheet being scored (not
  the baseline): `undotted_wire_crossings` lists `{x, y, wires}`, `wire_symbol_clearance`
  lists `{wire, symbol: {reference, unit, symbol_uuid}}` (or `null` when
  `score.wire_symbol_clearance` is `null` because `bounds_unresolved` is not empty), each
  list holds at most 50 entries, and `truncated` is `true` when either counted list is
  longer (or crossings alone when clearances are `null`). The counts, score, delta and
  verdict do not change, and wires over pins are not scored.
- `list_schematic_components` adds `uuid` to each returned component.

`wire_pin_overlap` entries count in `overlap_count`, so a sheet that reported zero can now
report findings. A caller that wants the old set of overlaps can skip entries of this
type.

No tool arguments or existing response keys change.
