# Net length fixture

`net_lengths_kicad10.kicad_dru` is the rules file `list_net_lengths` writes for the nets
`ARCS`, `R1_PAD1`, `THREE` and `COPPER_GRAPHIC`: one rule per net, each asking a length
no net reaches. `net_lengths_kicad10.drc.json` is the report kicad-cli 10.0.8 wrote for
`pcb_item_transform_kicad10/pcb_item_transform_kicad10.kicad_pcb`, copied as
`board.kicad_pcb` beside that rules file and no project file, with the arguments
`cli::run_drc` passes:

```text
kicad-cli pcb drc --output report.json --format json --schematic-parity board.kicad_pcb
```

The report is KiCad's, with its `date` key removed. Its `length_out_of_range` violations
give `ARCS` 17.9333 mm, `R1_PAD1` 1.5000 mm and `THREE` 7.0000 mm. `COPPER_GRAPHIC`, a
net of copper graphics alone, has none.

`net_lengths_kicad10_de.drc.json` is the report kicad-cli 10.0.9 on Windows wrote for the
same files with KiCad's language set to `Deutsch`, also without its `date`. It writes the
same lengths with a decimal comma: `17,9333 mm`.

`net_lengths::tests` hands each report to the tool through a fake kicad-cli, and checks
that the rules the tool writes for the first three nets begin this rules file.
