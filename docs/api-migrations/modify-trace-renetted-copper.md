### `modify_trace` puts back copper KiCad moves to another net (patch release)

Issue #1698. When KiCad commits an edit, it gives each connected run of tracks, arcs and
vias the net of the pads it reaches, or with none the net of one of its items. A segment
moved onto copper of another net could so take its whole run onto that net. `modify_trace`
read back the segment alone: it failed with `ipc_outcome_unknown` and left the run on the
other net, and when the segment kept its net but copper it reached was moved to it, the
call succeeded.

`modify_trace` now reads the nets of the board's tracks, arcs and vias inside its commit,
before the update, and again after it. When KiCad stored the segment on another net than
asked, or any other item on another net than before, the segment and each changed item are
put back as they were in a second commit, and the call fails with `plan_blocked`, one
reason per item naming its net and the net KiCad chose. When one of them changed again
before it could be put back, nothing is put back; when putting them back cannot be
confirmed, or was not done, the call fails with `ipc_outcome_unknown` naming the items to
inspect. KiCad's undo history holds both commits.

So a run's net is no longer changed through one of its segments: KiCad moving the rest of
the run with it is refused. A read of the board's copper that fails before the update now
refuses the edit, and one that fails after it gives `ipc_outcome_unknown`.
