### `export_specctra_dsn` exports custom-shape pads through KiCad's native exporter (patch release)

`export_specctra_dsn` used to refuse any board with a custom-shape pad in every
`native_bridge_mode`, with `error.kind: "handler_error"`, before the native
exporter was asked. Custom pads now pass the shared checks, and only KiCad's
native exporter writes them:

- With `native_bridge_mode: "prefer"` or `"require"`, the export succeeds when
  the KiCad 10 native bridge is available and its DSN passes adoption, as for
  any other board. KiCad writes each custom pad as a polygon. Adoption checks a
  custom pad's pin, net and placement as before, and that its copper is one
  polygon on each of the pad's layers. In the manifest, such a padstack has
  `shape: "custom"` and the anchor's size, and `supported_profile.pad_shapes`
  lists `custom`.
- `native_bridge_mode: "disable"`, and `"prefer"` when it falls back to the
  Rust writer, refuses with `error.kind: "plan_blocked"`
  (`operation: "export_specctra_dsn"`) and names the pad, before writing
  anything. To export such a board, install the native bridge and use
  `"prefer"` or `"require"`; a `"prefer"` refusal also lists why the native
  export was not used.
