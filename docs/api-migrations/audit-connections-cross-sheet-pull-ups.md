### `audit_connections` finds a global net's pull-up on any sheet (minor release)

`audit_connections` with `schematic_scope: "hierarchy"` and `run_design_review` judged
each sheet alone, so an I2C or reset pin was reported without a pull-up when its resistor
was on another sheet. They now leave out that finding when the net is named by a global
label or a global power symbol and any audited sheet pulls it up. What counts as a pull-up
is unchanged.

A net that crosses sheets by hierarchical labels is still judged per sheet, so it can
still be reported although a resistor on another sheet pulls it up. The file scope reports
the same findings as before, and so does each entry of `sheet_results`.

New keys:

- each `audit_connections` finding, in `run_design_review` too, names its `net` and says
  in `global_net` whether that net is global;
- the file result, and each entry of `sheet_results`, lists in `pulled_up_global_nets` the
  global nets the sheet counts as pulled up: every global net on a resistor with a pin on
  a power net (ground is one), that power net included.

Callers that filtered out these findings on global nets can stop. Nothing was renamed or
removed.
