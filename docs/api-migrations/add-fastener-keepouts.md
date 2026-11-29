### `add_fastener_keepouts` places keep-outs round fastener holes (minor release)

New tool in `pcb_rule_areas`. Pass `board`, `centers` (`[{x, y, name?}]` in mm, for
example hole centres from `get_component_pads`), copper `layers`, and either
`diameter_mm` or a named `fastener`. Each centre gets one rule area: a regular polygon
round a circle of that diameter plus `clearance_mm` on the radius. Every vertex lies
outside the circle and every edge is tangent to or outside it, so the rule area never
cuts into the circle. The vertex count is the smallest that keeps every vertex within
`max_error_mm` (default 0.005 mm, at least 0.002 mm) of the circle, with vertices on
whole micrometres for Freerouting.

`fastener` names a size at its standard's maximum: `iso7045_m2` to `iso7045_m4` (pan
head, ISO 7045 dk max), `iso4762_m2` to `iso4762_m4` (socket head, ISO 4762 knurled dk
max) and `iso7089_m2` to `iso7089_m4` (plain washer, ISO 7089 d2). The response's
`circle.fastener.source` names the table.

Keep-out flags default to tracks, vias and copper pours disallowed, pads and footprints
allowed; pass `keepout_*` to change them. Names default to `<name_prefix>_<n>`
(`KEEPOUT_1`, ...); a name already used by a zone on the board, or given twice, refuses
the plan as `plan_blocked`.

The default `dry_run` returns the polygons and a `plan_revision` covering the whole
board as read. Apply with `dry_run: false` and that revision as
`expected_plan_revision`; a board changed since the dry run refuses as `stale_target`
without writing. With the board open in KiCad, every keep-out is created in one undoable
commit, read back by KIID and followed by a zone refill. Otherwise the saved board is
written once and read back; the saved-file path writes only KiCad 10 boards (format
20260206 or later) and refuses older formats as `plan_blocked`.
