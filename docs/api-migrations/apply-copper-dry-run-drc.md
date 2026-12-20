### `apply_copper`'s dry run can check the plan with KiCad's DRC (minor release)

Issue #1718. A dry run with `drc: true` also runs kicad-cli's DRC on a copy of the board
KiCad holds with the planned tracks and vias added, under the net classes and custom rules
in the project's saved files, with the zones refilled and without the schematic parity
test. Its answer gains a `drc` object: `findings`, each DRC finding that names a planned
item, worst first, as `run_drc` lists it, each planned item named by its label (`planned`)
in place of the UUID it has on the copy alone, at most 50 (`finding_count`, `shown`,
`truncated`); `rules_at_kicad_limit`, the rules whose count reached KiCad's limit, of
which a finding naming a planned item may be missing; and `zones_refilled`,
`project_rules_applied` and `creepage_skipped`. `skip_creepage: true` leaves the project's
creepage constraints out, as in `run_drc`. Findings are reported, not refused; a DRC that
cannot run fails the call, as it fails `run_drc`.

When KiCad loads the copy it can move a planned item onto the net of the copper it
touches, as it does on apply, and checks it on that net: `copper_check` reports that
contact.

`drc: true` with `dry_run: false`, and `skip_creepage: true` without `drc`, are
`invalid_argument`. Without `drc`, nothing changes.
