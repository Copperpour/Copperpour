### `export_specctra_dsn` keeps fractional micrometres in via sizes (patch release)

Issue #1935. A net class's via diameter and drill were rounded to whole micrometres, so
KiCad's own DSN of a class with a 0.6004 mm via was refused with
`native DSN changed via geometry for class '<class>'`, and the Rust writer's DSN and the
session import used a 0.6 mm via instead of the class's. Via sizes are now kept to the
nanometre:

- `native_bridge_mode: "require"` exports such a board instead of refusing it as
  `plan_blocked`, and `"prefer"` uses KiCad's DSN instead of falling back to the Rust
  writer. A listed via of fractional size that no net's class uses is recorded as unused
  instead of refused with `native DSN via '<name>' is not a round through via`.
- The Rust writer's via padstacks have the class's diameter, to six figures as KiCad 10
  prints it. A locked via is compared with its class's via to the nanometre, so one that
  differs by less than a micrometre gets a `copperpour_locked_via_*` padstack of its own.
- The routing manifest moves to schema 13. A via padstack keeps the rounded `size_x_um`,
  `size_y_um` and `drill_um`, and adds `size_nm` and, for a used via, `drill_nm`.
- `plan_specctra_ses_import` and `apply_specctra_ses` place each via at the exact size and
  drill of the padstack the session names for it. They accept the via diameter Freerouting
  writes, twice the radius rounded to a step of the session's resolution: `8006` at
  resolution 10 for a 0.8005 mm via. KiCad's own import places such a via at the session's
  0.8006 mm. Manifests of earlier schemas import as before; one with `size_nm` or
  `drill_nm`, or a schema 13 one whose values no via can have, is refused.

Freerouting 2.5.0 shortens a via name such as `Via[0-1]_800.4:400.2_um` to
`Via[0-1]_800:400_um`, so its session of KiCad's DSN is refused as naming an unknown via
padstack; Freerouting 2.6.0 keeps the name. No change to calls is needed.
