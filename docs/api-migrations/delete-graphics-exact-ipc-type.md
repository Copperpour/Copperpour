### Live `delete_graphics` matches exact IPC graphic type names (patch release)

Live `delete_graphics` skips IPC messages whose declared type only ends in
the expected qualified name. This can change the match and deletion counts
when using a custom IPC peer. KiCad replies and saved-board deletion are
unchanged.

Custom peers should put the exact `kiapi.board.types.<Message>` name in the
last component of each graphic's protobuf `Any` type URL. The URL prefix can
vary, and a bare exact name also works.
