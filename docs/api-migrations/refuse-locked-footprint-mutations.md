### Footprint mutations now respect KiCad locks (minor release)

Previously, `move_component`, `rotate_component`, `flip_component`,
`set_component_placements`, `align_components`, and `delete_component` could change or
delete locked footprints without warning (#2168).

These tools now return `plan_blocked` before writing and name the locked targets.
A single locked target blocks the entire batch. The same check applies to dry runs
and closed-board edits where supported.

To override the lock for one call, pass `include_locked: true` (default `false`).
Moving, rotating, or flipping a footprint this way preserves its lock. To unlock it
permanently, use `edit_component` with `locked: false` on the live board.
