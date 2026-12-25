### `plan_routed_board_import` imports a board routed elsewhere (minor release)

The `autorouting` toolset gains `plan_routed_board_import`. It takes the `.kicad_pcb` a
script or another router wrote (`routed_board_path`), finds the straight tracks and vias
it has and the board KiCad holds (`board`) lacks, and grades them. It changes nothing. A
file that differs from the board in any other copper, a footprint's place or pads, a zone
or rule area, the outline or the copper layers is refused as `plan_blocked` with each
difference. So is a via that turns off a protection, such as tenting, that the board's
setup gives every via. When the file is in another KiCad version's format the refusal says
so: save the board in KiCad first and route a copy of that file.

The new copper is tested against the board's copper as `apply_copper` tests it, and
against itself. kicad-cli's DRC then runs on a copy of the board without it and a copy
with it, under the board's saved project and custom rules, with the zones refilled. A new
DRC error is `plan_blocked` with `drc.new_findings`, and so is a net with more missing
connections between items the board already had, as when a new track cuts through its
zone. New warnings are reported.

`success` is true only when every net with new copper is connected and none of it is below
its net class sizes, and `unproven` is empty. That lists each check new copper can fail
that the project ignores, that reached KiCad's limit or that found something the project
makes a warning, but for dangling ends, which are only in `drc.new_findings`;
`skip_creepage` when it left a constraint out, and a fault in the custom rules file, for
which KiCad leaves out every rule without saying so. `drc.project_rules_applied` is then
`false`: the custom rules are not known to have been applied. A text variable in that file
counts as such a fault, as KiCad expands it and Copperpour does not. `unproven` also names
two nets KiCad shows alike, as `/a/b` for `/a/b` and `/a{slash}b`, when a connection of
one is missing: the one with new copper then has the status `unknown`. When neither has
new copper, `nets_open_without_new_copper` lists the name they share, marked
`shown_for_two_nets`. With `success` false the plan can still be applied; `nets` says
which net is open, and under `narrowed` which copper is below its class: `class_size_mm`,
the `smallest_mm` there is, how many items and their length. A pair can be as narrow as
its class's pair width, and a microvia has the class's microvia sizes.

A net that has a copper zone and gets new tracks is named in `warnings`, as the tracks may
stand in for the zone. That leaves `success` as it is, so look at that net's new tracks
before applying the plan.

Apply the returned `plan_revision` with `apply_copper`: `dry_run: false`, the revision as
`expected_plan_revision`, and no `tracks` or `vias`. Such a plan is bound to the whole
board, KiCad's net classes and the rules and text variables in the project's saved files,
so a change of any makes it `stale_target`, where `apply_copper`'s own plans hold until
something they use changes. Save other Board Setup changes, such as constraints and
severities, before planning: KiCad's API does not give them, so neither the DRC nor
`stale_target` knows of them until then. The apply's answer counts the items and does not
list them, as a routed board has thousands. The board and an identical request of
`apply_copper` are otherwise treated as before.
