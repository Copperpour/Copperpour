# Planned copper DRC fixture

`issue_96_planned.drc.json` is the report kicad-cli 10.0.8 wrote for a copy of
`issue_96.kicad_pcb` with five planned items added as an `apply_copper` dry run with `drc`
adds them, a line each before the board's closing parenthesis: T1, T2, V1 and V2 of
`issue_95_ipc.README.md`, and T3, a 0.25 mm `NET_D` track from (106, 95.7) to
(114, 95.7) on F.Cu that passes R1's pads 0.1 mm from their copper. The lines are those
`pcb_copper_apply`'s served test `a_dry_run_with_drc_checks_a_copy_with_the_plan_added`
checks the copy for. It was checked with no project file and the arguments
`run_drc_as_project_with` passes with the zones refilled and no parity test:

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

The served tests hand this report to the tool through a fake kicad-cli. The ignored
`kicad_cli_reports_the_recorded_findings_on_the_copy` runs a real kicad-cli on the copy
and checks that it reports the same findings of the planned items.
