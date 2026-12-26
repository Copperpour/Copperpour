### An empty `reference` no longer picks a footprint to change (minor release)

Issue #1926. A board can hold footprints whose own reference is empty, such as logos and
mounting holes. `move_component`, `rotate_component`, `flip_component`,
`align_components` and `duplicate_component` took an empty string as the name of one, on
a live board and, for the first three, in a closed board file. They now refuse it as
`invalid_argument`, with nothing written, as `delete_component` already did. `error.field`
is `reference`, or `references[i]` for `align_components`. `dry_run` calls are refused
too. `plan_bga_fanout`, which pooled the pads of every such footprint, refuses it the
same way. So do `place_decoupling_caps`, for `ic_reference` and each entry of
`capacitor_references` (`capacitor_references[i]`), and `refine_placement_force_directed`,
for each entry of `references` (`references[i]`).

To flip such a footprint, pass its `kiid` with `reference: ""`. To move, rotate, align or
duplicate one, give it a reference in KiCad first. `find_component` still finds it by an
empty reference and reports its KIID.
