### `list_drc_exclusions` (minor release)

A new `verification` tool reads a board's DRC exclusions
([#33](https://github.com/Copperpour/Copperpour/issues/33)):
`list_drc_exclusions(board)`. It reads the exclusions stored under
`board.design_settings.drc_exclusions` in the saved `.kicad_pro` beside the board, then runs
kicad-cli DRC on the saved board with `--severity-exclusions`, which reports only the
excluded findings.

The response gives `count` and `exclusions`. Each exclusion has:

- `exclusion`: KiCad's key, verbatim;
- `comment`: the stored comment, null for a key an older KiCad stored without one;
- `finding_indexes`: the positions in `excluded_findings` of the findings it can be;
- `matches_current_finding`, which is:
  - false when this DRC excluded no finding the key can be. The finding may be gone, its
    check may not have run (an ignored check, listed in `ignored_checks`, or schematic
    parity without a schematic), or KiCad may have stopped recording that check at its
    per-check limit first.
  - true when that is provable.
  - null when KiCad's report does not show which key, or which custom rule of severity
    `exclusion` in the board's `.kicad_dru`, excluded a finding.

It also gives `excluded_findings` (each with its `comment`), `ignored_checks`, `sources` and
`source_evidence`.

These are refused, and no result is given:

- a board without a `.kicad_pro`: `file_not_found`, and no DRC runs;
- a `.kicad_pro` that is not JSON or holds an exclusion KiCad does not write:
  `malformed_file`, and no DRC runs;
- a project or `.kicad_dru` that changes while DRC runs: `conflict`.

KiCad 10 has no supported way to add or remove an exclusion outside its DRC dialog, so
this tool does not change exclusions. It runs kicad-cli DRC, as `run_drc` does, so
`call_tool` runs it only with `call_tool_allow_writes`. No existing tool's arguments or
responses change.
`verification` rises from 18 to 19 tools.
