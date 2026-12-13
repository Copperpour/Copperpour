### `transform_pcb_items` refuses group transforms on KiCad 10.0.9 (minor release)

Undoing a transform on KiCad 10.0.9 can drop group membership links. Both dry run
and apply now return `error.kind: "plan_blocked"` before making any changes if the
resolved selection touches a group and the bound PCB Editor reports 10.0.9, or its
version is unreadable or invalid. This includes selecting group members by reference
or item UUID without passing the group's UUID. Transforms that touch no group are
unaffected by this version check.

For group transforms, open the board in a supported editor such as KiCad 10.0.8
and make a fresh dry run before applying. If the editor version could not be read
or was invalid, restore the version response before replanning.
