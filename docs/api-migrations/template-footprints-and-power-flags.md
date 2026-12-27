### `apply_template` writes template footprints and power flags (minor release)

Template components may now carry a `footprint` string, and templates may list
`pwr_flags` nets. `apply_template` copies the footprint onto each placed
symbol and, after wiring, places a `PWR_FLAG` on one connected pin of each
listed rail. Results appear in `power_flags_placed` and
`power_flags_unresolved`; a blocked flag does not fail the call. Templates
without these fields behave as before.

Templates may also list pins in `no_connects` (for example `J.SH` or `U.4`).
After wiring, `apply_template` marks each listed pin that wiring did not use
with a no-connect flag and reports them in `no_connects_placed` and
`no_connects_unresolved`. Those pins do not appear in `unconnected_pins`.
