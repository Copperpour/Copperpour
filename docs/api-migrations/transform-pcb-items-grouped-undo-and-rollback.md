### `transform_pcb_items` keeps groups through undo on KiCad 10.0.9 and reports a dropped grouped commit as uncertain (minor release)

On KiCad 10.0.9, one undo after a grouped transform dropped footprints and
member groups from their groups. Grouped transforms now keep every group and
member through one undo on KiCad 10.0.9 as on earlier supported versions.

When a commit that sent a group is dropped, for example after KiCad refuses an
item or replies late, the tool now returns `error.kind:
"mutation_outcome_uncertain"` with the target and group UUIDs, instead of
`plan_blocked` or `ipc_batch_recovered`. KiCad's rollback can leave group
members outside their groups even when the board text reads as before. Check
those groups in KiCad before retrying. Transforms that touch no group are
unchanged.
