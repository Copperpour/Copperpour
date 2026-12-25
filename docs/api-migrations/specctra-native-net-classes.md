### Native Specctra export accepts net classes with equal rules (patch release)

`export_specctra_dsn` with `native_bridge_mode` set to `prefer` or `require` refused
KiCad's DSN (`require` returned `plan_blocked`; `prefer` fell back to the Rust writer) in
these cases, which it now accepts:

- Two or more net classes have the same track width, clearance and via. KiCad writes one
  DSN class for each, and the reason was
  `native DSN changed the routing-class count`.
- Every net is in a net class other than Default. KiCad still writes an empty
  `kicad_default` class, and the reason was
  `DSN contains an invalid or duplicate class 'kicad_default'`. When no other class
  uses the Default class's via, the DSN is still refused, now with
  `native DSN lists via ... of class 'kicad_default', which holds no net`: the session
  would repeat that via and could not be imported.
- A footprint on the back is saved at -90 degrees. The reason was
  `native DSN changed pin rotation for component ...`.

For an adopted native DSN, `routing_class_count` now counts the classes KiCad wrote that
hold a net, and each net's `class_name` in the manifest is its own KiCad class. The Rust
writer still groups nets by their rules, so the two modes can report different counts.

A DSN class whose width, clearance or via differs from the board's rules is still
refused; that reason now names KiCad's class and the net. Callers have nothing to
change.
