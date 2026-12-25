### `audit_connections` finds a rail by its supply pins (minor release)

Issue #1978. `audit_connections`, and `run_design_review` through it, counted a resistor
as a pull-up only when it reached a net with a usual rail name, and counted ground as such
a net. Now:

- a net with a part's supply pin on it is a rail, whatever its name (`IOVDD`), beside the
  names that counted before. A power symbol's own pin does not count;
- ground is not a rail: an I2C pin whose only resistor goes to ground is reported. A net
  is ground by its name (`GND`, `VSS`, `EARTH`) or by a part's `power_in` pin of such a
  name (`VSS` on a net called `0V`);
- a reset pin tied to ground by a resistor is not reported. That held for `GND`, `DGND`
  and `AGND`, and now holds for every net that is ground by the rule above.

`pulled_up_global_nets` therefore no longer lists nets tied only to ground.

New keys:

- each finding says in `check` which check it is from, `i2c_pull_up` or `reset_pull_up`;
- the file result, and each entry of `sheet_results`, lists in `pulled_down_global_nets`
  the global nets a resistor ties to ground, that ground included.

The tool's description no longer names checks for LED resistors, floating inputs and
shorted outputs: it never ran them. Use `run_erc` for undriven inputs and shorted outputs.
