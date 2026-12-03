### Unresolved per-user paths return structured errors (minor release)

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
