### Unresolved user paths and symbol preparation return structured errors (minor release)

When Copperpour cannot resolve the per-user path required by a tool, it
returns `plan_blocked`. `error.operation` names the tool, and `error.reasons`
and `message` explain which path could not be resolved and why. There is
no checked path in the response: the tool could not determine where to look.

This affects `load_user_config`, `save_user_config`, `get_effective_config`,
`list_design_rules`, `add_design_rule` with user scope, and listing,
registering and unregistering global footprint and symbol libraries. It
also applies to `download_jlcpcb_database` when no output path or configured
database path is available and the default per-user path cannot be resolved.
These requests still return `isError: true` before accessing their target.

`add_schematic_component`, `replace_component`, `apply_template`,
`add_power_symbol`, and `batch_add_power_symbol` now return `plan_blocked`
when they cannot resolve or prepare the requested library symbol. `message`
names the symbol and keeps the available lookup hints and suggestions. It
does not identify the underlying cause. `add_schematic_component` attaches
its failed preflight `outcome` with no completed placement.
`replace_component` requires a known unit count for the replacement symbol
before checking the requested or preserved units.

For `batch_place_components`, the failed entry reports `plan_blocked` in
`failures[].kind`. The diagnostic remains plain text in `failures[].message`
and `errors[]`. Other entries may still be saved; use the existing aggregate
`outcome` to determine what was applied. A blocked symbol edit does not
rule out ancillary lock or user-data migration activity.
