### `delete_sheet` removes a deleted project's records from shared child files (patch release)

When the last placement of a child sheet file is deleted, `delete_sheet` now also
removes that project's symbol instance records from the child file. Before, it
left them in place, and a later write from another project could fail with
`stale_target`. The `unlinked_symbol_instances` count in the response now includes
these records, so it can be higher than before for the same call.

Callers need no change to their arguments. If a caller compares
`unlinked_symbol_instances` against an earlier value, expect the new count.
