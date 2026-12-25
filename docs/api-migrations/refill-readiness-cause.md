### `refill_zones` and synchronized DRC say why KiCad could not be confirmed ready (patch release)

Issue #1879. After a zone refill or a save, `refill_zones`, `run_drc` and
`get_drc_violations` wait until KiCad accepts reads again. When that wait failed,
`error.reason` and the message said only `board readiness could not be established`.
They now add the cause: that KiCad was still busy when the 60s limit ran out, or the
error KiCad or the connection gave. `save_project` and `set_teardrop_settings` use the
same wait and already gave KiCad's error; they now name the limit too.

Other `mutation_outcome_uncertain` errors of `run_drc` and `get_drc_violations`, such as a
`kicad-cli` failure after a synchronized save, keep their full cause in the same way.

The error kind, the recovery advice and the length of the wait are unchanged. The kind is
the same for both causes: read `error.reason` to see which one it was, and do not compare
its whole text.
