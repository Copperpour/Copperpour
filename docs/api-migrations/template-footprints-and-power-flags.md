### `apply_template` writes template footprints and power flags (minor release)

Template components may now carry a `footprint` string, and templates may list
`pwr_flags` nets. A template whose component `footprint`, `pwr_flags` or
`no_connects` has the wrong JSON type is refused as `invalid_argument` for
`template_id` before anything is written. `apply_template` copies the footprint
onto each placed symbol and, after wiring, places a `PWR_FLAG` on one connected
pin of each listed rail. Results appear in `power_flags_placed` and
`power_flags_unresolved`; a blocked flag does not fail the call. If the saved
sheet already has a `power_out` pin on that net, including an existing
`PWR_FLAG`, no flag is written and the rail is reported in
`power_flags_placed` with `already_driven: true` and its `driven_by` pins. When wiring puts a
template `power_out` pin on a saved net that already has a `PWR_FLAG`, the
flag is not removed; it is reported in `redundant_power_flags` with the `net`,
the `flag` reference and its `driven_by` pins so the caller can delete it. A
flag on a pin that already has its rail reports `already_connected` and
`existing_reference` instead of a new `symbol`. Placement warnings from the
write (`text_overlaps`, `bounds_unresolved`) are kept on the placed entry when
they are not empty. Templates without these fields behave as before.

Templates may also list pins in `no_connects` (for example `J.SH` or `U.4`).
After wiring, `apply_template` hands each listed pin that wiring did not use to
`batch_add_no_connect` by name, so the handler checks saved connectivity, and
reports the pins it flagged in `no_connects_placed` and the rest in
`no_connects_unresolved`. Those flagged pins do not appear in
`unconnected_pins`. A write that may have landed after replacement, for a power
flag or a no-connect flag, returns `mutation_outcome_uncertain` instead of an
unresolved entry. That result keeps the completed work (`components_placed`,
connections, and marker results), names the uncertain target in
`uncertain_target` (`kind`, `net` and `pin`, or `pins`), and lists markers it
did not attempt in `markers_not_attempted`. The context also keeps
`redundant_power_flags` when the check ran before the uncertain write; it
omits the field when the check did not run.
