### A malformed reply while choosing between KiCad endpoints is a `handler_error` (minor release)

When several KiCad IPC endpoints are running and Copperpour has to ask them
which one holds the requested board, an endpoint may answer that question with
a reply that is not a KiCad IPC response, or one with no status or an unknown
status code. Board-targeted tools used to refuse that as
`ambiguous_open_board`; `move_schematic_objects_between_sheets` and
`apply_schematic_split` refused it as `plan_blocked`. They now fail with
`handler_error`, which issue-report capture records. `update_pcb_from_schematic`
reports it as its usual `conflict` without an error kind, which capture also
records. Tools that return an `outcome` still return one, with status `failed`.
The message says that no edits were sent and the board file was not modified,
and names the endpoint and the board. As before, Copperpour edits nothing in KiCad or on disk.

Nothing else changes about which endpoints are asked: a selected endpoint that
holds the board is still used without asking the others, and two endpoints
holding the board are still `ambiguous_target`. Replies such as `AS_NOT_READY`
or `AS_BUSY`, an endpoint that cannot be reached and a reply that never
arrives keep their existing results. A single endpoint with no siblings keeps
its error kind; its `error.reason` for a malformed reply now includes "the
reply is not a well-formed KiCad IPC response".

Do not retry this error automatically: check the KiCad instance behind the
named endpoint first.
