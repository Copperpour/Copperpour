### `add_drc_exclusion` and `remove_drc_exclusion` edit the exclusions of a KiCad 11 board (minor release)

Two new tools in the `verification` toolset add or remove one DRC exclusion of a saved
board ([#33](https://github.com/Copperpour/Copperpour/issues/33)):

- `add_drc_exclusion` takes a finding's `rule`, `description` and item `uuid`s as
  `run_drc` returns them, and a `comment` with the reason it is accepted. Ask the user
  for that reason. When several findings that are not excluded yet agree in all three, the
  call is refused as `ambiguous_target`: pass one of the `candidates` as `candidate`.
- `remove_drc_exclusion` takes an `exclusion` as `list_drc_exclusions` returns it.

KiCad writes an added exclusion itself. Its headless API server runs the DRC on a private
copy of the project and saves the finding there as an exclusion, and that entry goes into
the project's `.kicad_pro` unchanged. A kicad-cli DRC of the board follows either edit. It
has to report the added exclusion's finding as newly excluded, and after a removal it must
exclude no finding that only the removed exclusion explains. Otherwise the answer is
`mutation_outcome_uncertain`: the project file has changed, so check it with
`list_drc_exclusions` before retrying.

Both tools need KiCad 11's kicad-cli (an older one is `unsupported_capability`), a board
that KiCad 11 has saved, and its project closed in KiCad. An open board is refused,
because in 11.0.0-rc1 its next DRC drops exclusions added over the API and restores
removed ones.

These findings are refused: one without items, such as `missing_footprint`; several that
KiCad cannot tell apart; and one whose exclusion KiCad cannot read back from its project,
because it has more than four items or is on the board itself or its drawing sheet.
One that depends on the project's path or git state, such as one on a text that shows
them, can be refused as `stale_target`, because KiCad checks a copy.
