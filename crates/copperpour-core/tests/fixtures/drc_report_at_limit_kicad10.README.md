# DRC report at KiCad's limit

`drc_report_at_limit_kicad10.json` is kicad-cli 10.0.8's DRC report on a board that
breaks one check more often than KiCad's DRC records it. Thirty identical texts on
F.Silkscreen at one point make 435 overlapping pairs, and the report holds 199
`silk_overlap` warnings, KiCad's limit for any check other than `clearance` and
`unconnected_items`. Ten such texts give 45 `silk_overlap` and twenty give 190, one per
pair, so the limit, not the board, sets the 199.

## How it was made

With Copperpour 0.18.0 over stdio, on a board no KiCad session had open:

1. `create_project` with `name` `drc_report_at_limit`;
2. `load_toolset` `pcb_board`;
3. `add_board_outline` from (0, 0) to (100, 100);
4. thirty `add_board_text` calls with `text` `OVERLAP` at (50, 50), on the default layer,
   which the tool answered as `F.SilkS`.

Then, in the project's directory, the DRC that `run_drc` runs:

```text
kicad-cli pcb drc --output report.json --format json --schematic-parity drc_report_at_limit.kicad_pcb
```

The fixture is that report, byte for byte.

## Tests using this fixture

- `crates/copperpour-core/src/tools/drc_host_tests.rs`,
  `drc_tools_name_the_rules_whose_count_reached_kicads_limit`: the stand-in kicad-cli
  returns this report, and both DRC tools name `silk_overlap` at 199.
