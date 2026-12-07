### `save_project` waits up to 120 s for KiCad to write the board (minor release)

KiCad answers a save only once the board file is written. `save_project`, and the save
`run_drc` makes with `sync_live_board`, used to give up on that answer after 30 s like
every other KiCad request, and reported the save's outcome as unknown even when KiCad
went on to write the file. They now wait up to 120 s for the save's answer; other
requests keep the 30 s wait. A save still unanswered after 120 s keeps the unknown
outcome. A client that bounds its own tool calls should allow a save that long.
