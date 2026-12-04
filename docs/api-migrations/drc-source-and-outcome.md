### DRC reports the checked board snapshot and check coverage (minor release)

`run_drc` and `get_drc_violations` report `sources` and `source_evidence` in their
summaries and optional full reports. `source_evidence.board_sha256` identifies the
stable saved PCB bytes before and after the CLI check. The CLI still reads the
saved board; `live_board_synced` records an exact-board save verified before it ran.
An observed parity comparison also identifies its separate saved schematic root,
including the legacy `.sch` root when KiCad falls back to one.
Saved-only runs now return `conflict` without a report if the board changes during
the check. Complete other board edits before running DRC.
Before starting the CLI, a missing saved board returns `file_not_found` and a
non-regular board path returns `invalid_argument`.
The report destination may not replace the board, its direct DRC sidecars, or a
schematic sheet, or create a directory at one of their paths. Use a separate
report path with a non-schematic extension. Copperpour refuses publication
if it cannot establish that the path is separate from the board and its
same-stem sidecars.
If the destination changes after preflight, publication can return `conflict`
with the DRC receipt.

Both summaries now carry `outcome`, `ignored_checks`, `creepage_skipped`, and
`ownership_diagnostic`. Existing totals and filters keep their meaning. Check for
`outcome.status: "partial"` before interpreting zero violations: KiCad can return
findings without checking every category. Disabled rules in `ignored_checks` were
not evaluated. `ignored_checks_diagnostic` explains a malformed list; `null`
`ignored_checks` does not mean KiCad evaluated every rule. A malformed findings
category fails the check; an omitted optional category remains unavailable.
If report publication fails after a verified save, the error retains the DRC
receipt and coverage diagnostics. Use saved-file DRC
to recover the report without repeating live refill or save. A report destination
locked by KiCad retains its typed refusal even after a synchronized save. Inspect
the output first when `report_publication` is `unverified`:
`mutation_outcome_uncertain` names the report path because the write might
already be on disk. If synchronization fails after KiCad accepts the fill request,
`zone_refill_requested` records the request without claiming that the fill
completed. If the check itself fails after verifying a
save, compare `last_verified_save.board_sha256` with the current saved PCB. A
matching digest permits a new saved-file check against the current rules and
schematic; it does not reproduce an earlier report.
