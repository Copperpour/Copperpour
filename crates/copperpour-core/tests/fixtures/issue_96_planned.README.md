# Planned copper DRC fixture

`issue_96_planned.drc.json` is the report kicad-cli 10.0.8 wrote for a copy of
`issue_96.kicad_pcb` with five planned items added as an `apply_copper` dry run with `drc`
adds them, a line each before the board's closing parenthesis: T1, T2, V1 and V2 of
`issue_95_ipc.README.md`, and T3, a 0.25 mm `NET_D` track from (106, 95.7) to
(114, 95.7) on F.Cu that passes R1's pads 0.1 mm from their copper. The lines are those
`pcb_copper_apply`'s served test `a_dry_run_with_drc_checks_a_copy_with_the_plan_added`
checks the copy for. It was checked with no project file, the zones refilled and no parity
test. The tool passes `--severity-all` too, which adds only the findings a project excludes:

```text
kicad-cli pcb drc --output report.json --format json --refill-zones issue_96.kicad_pcb
```

The report is KiCad's, with its `date` key removed. Of the planned items, it lists T3's
clearance violation with R1 pad 1 (`NET_A`), T3 not connected to R2 pad 2 nor to T1, T1,
T2 and T3 dangling, and V1 and V2 dangling. T2 and V2 are named on `NET_C` and `NET_A`,
the nets of the pads they touch: when KiCad builds the board's connectivity it moves a
track, or a via not marked free, onto the net of the pads its copper connects to, when
those are of one net (`propagateConnections`,
`pcbnew/connectivity/connectivity_algo.cpp`), so the DRC checks them on that net.
`kicad-cli pcb upgrade --force` of the same copy writes each item back with the same
tokens, T2 and V2 on those nets.

`issue_96_planned_unconnected_ignored.drc.json` is the report kicad-cli 10.0.9 wrote for the
same copy and arguments, with an `issue_96.kicad_pro` beside it that sets
`board.design_settings.rule_severities.unconnected_items` to `ignore`, its `date` key
removed too. `unconnected_items` is there and empty, where the same kicad-cli lists the same
number of missing connections as above, 4, without the project; only `ignored_checks` names
the check.

`issue_96_moved_excluded.drc.json` is the report kicad-cli 10.0.9 wrote for a copy of the
board with two other tracks added, 0.25 mm on F.Cu: a `NET_D` one from (122, 100) to
(125, 100), which KiCad moves onto `NET_C`, the net of the stub it ends on, and a `NET_C`
one from (120, 100) to (121, 100). `issue_96_moved_excluded.kicad_pro` was beside it as
`issue96.kicad_pro`, the name it has inside. KiCad 10.0.9's `pcbnew.SaveBoard` saved it, from
a project with nothing but two exclusions: the missing connections the same kicad-cli
reported without it, named by the UUIDs the tool gives the planned tracks. The arguments
had `--severity-all`, which lists the excluded findings too, each marked `excluded`;
without it, KiCad leaves them out and says nothing of them. The `date` key is removed. At
both ends of the gap from (120, 100) to (115, 106) a track ends on a via, and which of the
two KiCad names there changes from run to run.

The served tests hand these reports to the tool through a fake kicad-cli. The ignored
`kicad_cli_reports_the_recorded_findings_on_the_copy` runs a real kicad-cli on the copy
and checks that it reports the same findings of the planned items;
`kicad_cli_reports_a_moved_or_excluded_gap` does the same for the third report.
