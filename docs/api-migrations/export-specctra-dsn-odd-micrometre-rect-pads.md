### `export_specctra_dsn` adopts KiCad's DSN for rectangular pads of an odd micrometre size (patch release)

KiCad's native exporter writes a rectangular pad's corners as half its size, so a
side of an odd number of micrometres puts them on a half micrometre, for example
`(rect F.Cu -362.5 -261 362.5 261)` for the stock
`Sensor_Audio:Knowles_LGA-5_3.5x2.65mm`'s 0.725 x 0.522 mm pads. Native adoption
used to refuse such a board with
`native correlation requires integer-micrometre rectangle corners`. It now compares
those corners exactly. When the KiCad 10 native bridge is available and its DSN
passes the remaining adoption checks:

- `native_bridge_mode: "require"` exports the board instead of refusing it as
  `plan_blocked`.
- `"prefer"` uses KiCad's DSN (`method: "kicad10_native_actionplugin"`) instead of
  falling back to the Rust writer (`"kicad_ipc_snapshot"`). A board that also has a
  custom-shape pad, which the Rust writer refuses, now exports.

Otherwise `"prefer"` falls back to the Rust writer as before, and `"disable"` is
unchanged.
