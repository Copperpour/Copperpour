### `save_project` waits up to 120 s for KiCad to write the board (minor release)

KiCad answers a save only once the board file is written. `save_project`, and the save
`run_drc` and `get_drc_violations` make with `sync_live_board`, used to give up on that
answer after 30 s like every other KiCad request, and reported the save's outcome as
unknown even when KiCad went on to write the file. They now wait up to 120 s for the
save's answer; other requests keep the 30 s wait. A save still unanswered after 120 s
keeps the unknown outcome. A client that bounds its own tool calls should allow the
whole call more than 120 s, since the board lookup comes before the save and the DRC
tools check the board after it, and should not take its own timeout as a sign that the
save did not happen.
