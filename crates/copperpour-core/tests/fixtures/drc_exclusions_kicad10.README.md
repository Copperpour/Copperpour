# DRC exclusions fixtures

The project files of two of KiCad's own QA projects, which store DRC exclusions, copied
unmodified from KiCad 10.0.8's source tree (`qa/data/pcbnew`, tag `10.0.8`,
GPL-3.0-or-later), with the reports kicad-cli wrote for their boards on Linux:

```text
kicad-cli pcb drc --output <project>.drc.json --format json --schematic-parity \
    --severity-exclusions <project>.kicad_pcb
```

The boards are not copied. The tests' fake kicad-cli returns these reports for a stand-in
board, and nothing in them reads the board. They are KiCad 10.0.8's
`qa/data/pcbnew/issue17429.kicad_pcb` (SHA-256
`f8aa6574ab3fbfe0d9620f200a5e1f2dd40abbfbc3f97ed1fa61665f5d21c47f`) and
`qa/data/pcbnew/issue14008.kicad_pcb` (SHA-256
`5a42cd842adb4b63c83add9d80ff421165e4d722012fd18e6fb17fb29fd8ca3e`).

`--severity-exclusions` alone makes kicad-cli list only the excluded findings. Each has
`"excluded": true` and the stored `"comment"`. The reports' `source` names the original
board. Neither project has a schematic, so kicad-cli wrote empty `schematic_parity` arrays
and printed that it did not run the parity test.

| Fixture | Stored exclusions | Report |
|---|---|---|
| `drc_exclusions_issue17429.kicad_pro`, `.drc.json` | 3 `annular_width`, 7 `unconnected_items`, as `[key, ""]` pairs | kicad-cli 10.0.8: all 10 findings excluded |
| `drc_exclusions_issue14008.kicad_pro`, `.drc.json` | 1 `via_dangling`, a bare key from before KiCad stored comments | kicad-cli 10.0.8: none excluded |
| `drc_exclusions_issue14008_rule.drc.json` | as above, with `drc_exclusions_rule.kicad_dru` beside the board | kicad-cli 10.0.9: the via excluded |

In `issue17429` each `annular_width` finding names the via its key names. The
`unconnected_items` keys are matched on their check and position
(`BOARD::ResolveDRCExclusions`, `pcbnew/board.cpp`). Their item ids are not the
findings': key `40bfd180…|3849f54e…` excludes the finding `a9d1c759…|3849f54e…`. In
`issue14008` the via the key names (`63bbfb0d…`) is still dangling, and kicad-cli
`--severity-all` reports it, but at (139.0142, 55.499) where the key has (139.05, 55.475).
So the key excludes nothing.

`drc_exclusions_rule.kicad_dru` is a one-rule file written for this fixture. Its rule
gives `via_dangling` the severity `exclusion`. With it, kicad-cli 10.0.9 reports the
moved via as excluded with an empty comment, although no stored key matches it
(`MARKER_BASE::IsTreatedAsExcluded`, `include/marker_base.h`). kicad-cli 10.0.9 writes the
same findings as 10.0.8 for the two reports above.

`list_drc_exclusions`' tests in `crates/copperpour-tools-pcb/src/tools/drc_exclusions.rs`
read these files.
