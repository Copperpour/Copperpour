### `set_footprint_metadata` sets net-tie pad groups (minor release)

`set_footprint_metadata` accepts `net_tie_pad_groups`, an array of strings, each the
numbers of the pads one net tie joins, separated by commas, such as `["1, 2"]`. It
replaces the footprint's `(net_tie_pad_groups …)` block, placed after `attr` as KiCad
writes it. Each pad number is trimmed and the numbers joined with `", "`, as KiCad's own
net ties hold them, so `"1,2"` is written as `"1, 2"`. An empty array removes the block.
The groups are then checked as placement and `update_footprints_from_library` check
them: a group naming a pad the footprint does not have, a pad in two groups, or an
empty pad number between commas is refused as `invalid_argument` on
`net_tie_pad_groups` before anything is written. The response reports `previous` and
`current` groups under `changes.net_tie_pad_groups` when they change.

A footprint of format 20220815 or older whose tags start with `net tie` ties every pad
without a block. Setting groups on it is refused as a pad in two groups, and an empty
array leaves that tie in place. Run `upgrade_library` on its `.pretty` directory with
`dry_run: false` first.

`get_footprint_info` now always returns `net_tie_pad_groups`, the groups the file's
`(net_tie_pad_groups …)` block lists, or an empty array.

`set_footprint_graphics`' description now lists the fields each item type takes and says
that an item has no `layer`; its behavior is unchanged.
