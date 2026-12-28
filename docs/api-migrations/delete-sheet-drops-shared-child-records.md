### `delete_sheet` removes a deleted project's records from shared child files (patch release)

When the last placement of a child sheet file is deleted, `delete_sheet` now also
removes that project's symbol instance records from the child file. Before, it
left them in place, and a later write from another project could fail with
`stale_target`. The `unlinked_symbol_instances` count in the response now includes
these records, so it can be higher than before for the same call.

Callers need no change to their arguments. If a caller compares
`unlinked_symbol_instances` against an earlier value, expect the new count.

Deleting the only placement of a child file that still holds this project's
symbol records is now refused with `conflict` while KiCad has that child file
open, because the child is written in the same transaction as the parent. A
child with no records to remove is not in the transaction, so an open child does
not block the delete. Before, the call succeeded. Close the child in KiCad and
retry.

A child file outside the deleted sheet's parent folder, or a child file that is a
symlink, is not changed, so its record stays in place. The delete still succeeds.

If a child file that loads, and that no placement remains for, cannot be read
again or patched, the call fails and nothing is written. Before, the record was
left in place and the delete succeeded.
