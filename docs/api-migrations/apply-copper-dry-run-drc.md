### `apply_copper`'s dry run can check the plan with KiCad's DRC (minor release)

Issue #1718. A dry run with `drc: true` also runs kicad-cli's DRC on a copy of the board
KiCad holds with the planned tracks and vias added, under the net classes and custom rules
in the project's saved files, with the zones refilled and without the schematic parity
test. Its answer gains a `drc` object: `findings`, each DRC finding that names a planned
item, worst first, as `run_drc` lists it, each planned item named by its label (`planned`)
in place of the UUID it has on the copy alone, at most 50 (`finding_count`, `shown`,
`truncated`); `rules_at_kicad_limit`, the rules whose count reached KiCad's limit, of
which a finding naming a planned item may be missing (a finding the project excludes
counts here, as it does towards KiCad's limit); and `zones_refilled`,
`project_rules_applied` and `creepage_skipped`. `skip_creepage: true` leaves the project's
creepage constraints out, as in `run_drc`. Findings are reported, not refused; a DRC that
cannot run fails the call, as it fails `run_drc`.

`drc.open_nets` lists each net of the plan that would still be missing connections, with
their `unconnected_count`. A gap between two items already on the board names no planned
item, so it is counted here and not in `findings`. The list is whole only when
`open_nets_complete` is true. When it is false, `open_nets_diagnostic` says why, and a net
that is not listed can still be open: the project ignores `unconnected_items`, kicad-cli
did not report that check or which checks are ignored, KiCad stopped recording it at its
limit, the net of a missing connection could not be read, or KiCad shows two nets of the
board by one name, as `/a/b` for `/a/b` and `/a{slash}b`, and a connection of one is
missing. A connection the project's DRC exclusions exclude is still missing, so it is
counted here, though `findings` leaves it out as `run_drc` does.

When KiCad loads the copy it can move a planned item onto the net of the copper it
touches, as it does on apply, and checks it on that net: `copper_check` reports that
contact. `open_nets` counts a gap on the net KiCad finds its copper on. Pads keep their
net, so a gap between two pads is always counted. Where two planned items on different
nets touch, which `copper_check` does not test, a via or track that reaches no pad can
move to the other net and its gap goes with it; the apply finds the move and removes the
batch.

`drc: true` with `dry_run: false`, and `skip_creepage: true` without `drc`, are
`invalid_argument`. Without `drc`, nothing changes.
