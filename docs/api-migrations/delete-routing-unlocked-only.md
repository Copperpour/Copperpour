### `delete_routing` can keep locked items with `unlocked_only` (minor release)

Issue #2116. With the new optional `unlocked_only: true`, default `false`,
`delete_routing` with `nets` or `all` deletes only unlocked tracks, arcs and vias and
keeps locked ones. Items whose lock state KiCad does not report as unlocked still count as
locked. Both dry runs and applies then include four new keys: `kept_locked`, up to `limit`
UUIDs (default 50), `kept_locked_count`, `kept_locked_shown` and `kept_locked_truncated`.
Per-net figures, `restore_plan` and `not_restorable` cover only what is deleted, and
`locked_deleted_count` is 0. If every selected item is locked, `changed_count` is 0, the
kept items are listed, and the apply answers `unchanged: true` without opening a commit.

Passing `unlocked_only: true` with `include_locked: true` returns `invalid_argument` on
`unlocked_only`. A locked item named in `uuids` still refuses with `plan_blocked`, even
with `unlocked_only: true`, because a filter does not skip an item the caller named; leave
it out of `uuids`, pass `include_locked: true`, or unlock it first. The plan revision and
the check inside the commit cover the whole selection, kept items included, so with `nets`
or `all`, locking or unlocking an item after the dry run makes the apply `stale_target`
and deletes nothing. An `unlocked_only` dry-run revision is not valid for an apply without
it, so `include_locked: true` cannot delete items the dry run showed as kept.

Existing calls need no change. Without `unlocked_only`, the behavior, response keys and
revision stay the same; only the refusal text for a locked item now also names
`unlocked_only: true` for `nets` and `all`, or leaving the item out of `uuids`. Pass
`unlocked_only: true` with `nets` or `all` when clearing unlocked routing, such as an
autorouter's output, from nets that also hold locked pre-routes.
