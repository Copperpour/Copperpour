### `add_board_outline` runs its outline in one KiCad commit over live IPC (patch release)

Over live KiCad IPC, `add_board_outline` sent its lines and arcs as one `CreateItems`
batch outside a client commit. KiCad then publishes the items it accepted even when it
rejects others, so one rejected primitive left a partial outline on the live board, and
a retry added a second one.

The batch now runs inside one client commit, and Copperpour asks KiCad to drop it when
a primitive is rejected. When KiCad acknowledges the drop, the call fails with
`handler_error` and `recovery.evidence.rollback` is `"confirmed"`, with the
`commit_id`. When the drop is not acknowledged, the call fails with
`ipc_outcome_unknown` instead. The saved board file is not modified either way, and the
recovery guidance still says to inspect the live board before retrying.
