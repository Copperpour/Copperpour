### `add_zone` refuses a busy KiCad and an absent layer by kind (minor release)

On a live board, `add_zone` (and its alias `add_copper_pour`) used to return a generic
`handler_error` in three cases a caller can act on. Each now has its own answer:

- KiCad answers the zone's `CreateItems` with `AS_BUSY` (an interactive tool, a dialog
  or a zone fill holds the PCB editor): `plan_blocked` with `error.operation` `zone`,
  the reason in `error.reasons`, and `recovery.evidence.status` the KiCad status. KiCad
  created nothing. Finish or cancel what holds the editor, then retry. This refusal is
  no longer captured as an issue report.
- KiCad creates the zone but answers the refill after it with `AS_BUSY`: the call
  succeeds with the new `zone_id`, `zones_refilled: false` and a `warning` to run
  `refill_zones` once KiCad is free. Do not add the zone again.
- `layer` is not enabled on the board, such as `In1.Cu` on a two-layer board:
  `invalid_argument` on `layer`, listing the enabled layers, before anything is sent.
  KiCad used to reject the zone as a generic item rejection.

A KiCad that is still starting is unchanged: it answers every request with
`AS_NOT_READY`, including the board lookup before `CreateItems`, so `add_zone` still
returns a reported `handler_error`, as other tools that write to a live board do.
