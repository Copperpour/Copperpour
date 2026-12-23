### `repeat_layout` names what each footprint was matched to (minor release)

Each entry of `placements` in `repeat_layout`'s reply, applied or `dry_run`, on a live or
a closed board, gains two keys. `counterpart_reference` is the footprint on the anchor's
placement whose pose it takes, and `target_reference` is the anchor of its own placement,
as in `routing.targets`. The reply did not say which footprints it had matched, so a
caller had to work that out from their symbol instance paths.

No existing key changes.
