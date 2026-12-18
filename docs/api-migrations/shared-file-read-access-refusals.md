### Denied document reads return `file_not_found` (patch release)

The shared saved-file readers now return `file_not_found` with `error.path`
and `error.absolute_path` instead of a reportable `handler_error` when read
permission is denied or another program blocks read sharing on Windows. This
includes optional reads: only a missing file counts as absent.

Check `message` before creating a file. If the file exists but cannot be read,
fix read permissions or close the program holding it and retry. If access to
the parent directory is denied, check the path and permissions first.

`import_jlcpcb_part` stops if deleting the old symbol fails. A symbol absent
from a readable library still imports normally. If deletion returns
`mutation_outcome_uncertain`, reload the library to see whether the old symbol
remains. If deletion succeeded but the next read is denied, `message` names the
removed symbol and library. Inspect the library before retrying.

A denied read of the footprint to replace can follow a successful symbol
write. Inspect `imported.symbol_path` before retrying.
`imported.footprint_path` is null in this case, `error.path`
names the unreadable file and placement has not started. A denied read
while attaching a model still carries the model recovery details.

If `apply_template` has already placed parts and a net's wiring step cannot
read the sheet, check `connections_unresolved` when final verification
succeeds. Finish the missing connections rather than placing the parts again.

Closed-board placement and mounting-hole insertion now distinguish the
document read from lock and writer errors. A `NotFound` or `InvalidData`
I/O error at those other stages no longer implies a missing or malformed
board. A failed readback after replacement still requires inspection before
retrying.
