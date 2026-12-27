# Routed board import DRC fixtures

`issue_96_import_before.drc.json` and `issue_96_import_after.drc.json` are the reports
kicad-cli 10.0.9 wrote for `issue_96.kicad_pcb` as it is, and for a copy with T1 and V1 of
`issue_95_ipc.README.md` added as `plan_routed_board_import` adds them: a line each before
the board's closing parenthesis, with the UUID the tool gives the item. There was no project
file. Each was recorded with the board under its report's name:

```text
kicad-cli pcb drc --format json --severity-all --refill-zones --units mm --output report.json issue_96_import_before.kicad_pcb
```

The tool also passes `--all-track-errors`, and leaves out `--units mm`, KiCad's default.
With its arguments kicad-cli 10.0.9 reports the same findings. Only which item it names at
one end of a `NET_C` gap differs, and that changes from run to run.

The reports are KiCad's, with the `date` key removed. The second has three findings the first
does not: T1 and V1 dangling, and T1 not connected to R2 pad 2. Both have the board's
`invalid_outline` error, on an item KiCad calls `PCB` and gives another UUID each time it
loads a board, so a UUID alone does not show that two findings are the same.

The served tests of `plan_routed_board_import` hand these reports to the tool through a fake
kicad-cli, some with a value changed as the test says.
