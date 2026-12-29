### `audit_connections` counts each resistor of an array alone (patch release)

Issue #1985. `audit_connections`, and `run_design_review` through it, took all pins of a
symbol whose reference starts with `R` as one resistor. With one resistor of an array on a
rail, the nets of all the others counted as pulled up, and a missing pull-up was not
reported. Now a resistor pulls only the net at its other end:

- the pins `R1.1` and `R1.2` of KiCad's `R_Pack` symbols are one resistor, and each
  resistor of an `R_Network` symbol runs from its pin `common`;
- a unit of two pins, as in the `_Split` symbols, is one resistor whatever their names;
- a larger part with other pin names (a divider, a potentiometer, a shunt, an array from
  elsewhere) pulls nothing, so a pin it does pull up is reported;
- a resistor with both ends on one net pulls nothing.

`pulled_up_global_nets` and `pulled_down_global_nets` follow the same rules. No argument
or key changes.
