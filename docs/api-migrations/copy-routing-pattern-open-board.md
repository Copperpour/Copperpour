### `copy_routing_pattern` supports open boards and skips generated vias (minor release)

Issue #2113. Before this change, `copy_routing_pattern` returned `conflict` on a board
open in KiCad and copied nothing. It now writes copies into the open board over KiCad's
IPC API in one unsaved undo step ("Copy routing pattern") and reads them back, seeing
unsaved edits. Callers that relied on `conflict` now get the copy. Failures on an open
board never fall back to editing the file. When KiCad is running but answers with an
error that does not say whether the board is open (for example while starting), the call
is now refused instead of editing the file. When KiCad is not running, has only its
project manager open with no PCB editor, or does not have this board open, the file is
edited as before, unless this server session saw the board open in KiCad with no evidence
of a clean close or KiCad cannot be reached while its lock file is beside the board. In
those cases, the file is not written, and the call is refused with `editor_unavailable`
when KiCad runs with no PCB editor open or `unsafe_file_fallback` when KiCad is not
running, cannot be reached, or does not have the board open (as before when a lock file
is present and KiCad cannot be reached). Reopen the board in KiCad, save it, and retry.

Unlike a closed board, the open board refuses the whole call with `plan_blocked` if any
copy would touch a pad, track, arc, or via of another net or with no net. There is no
override; `copper_check` lists every conflict, and zones and clearance are not checked.
If KiCad still stores a copy on another net or changes the net of other existing copper,
a second commit removes all copies and puts the other items back on their nets, and the
call returns `plan_blocked`. If KiCad does not confirm a commit, the call returns
`ipc_outcome_unknown`. Closed boards still write to the file without this check.

Replies that copy items on an open board add `source: "ipc_readback"`, `undo`, and
`copper_check`, and omit `warning`. On KiCad before 10.0.7, `not_carried` names source
items whose solder mask opening, via free flag, or teardrop settings the API omits. On
both open and closed boards, KiCad 11 stitching or guard area vias are now skipped in
`excluded_generated` instead of copied.

Check `excluded_crossing`, `excluded_generated`, and `not_carried`. On `plan_blocked`,
choose another destination, map destination nets in `net_map`, or clear the named
copper, then copy again. On `ipc_outcome_unknown`, inspect the board in KiCad before
copying again, because the copies may already be there.
