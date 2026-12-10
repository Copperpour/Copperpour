### `validate_for_manufacturing` and `run_design_review` name the DRC checks set to ignore (minor release)

When the tool has a parsed DRC report, its DRC summary (`drc` in
`validate_for_manufacturing`, `design_review.drc` in `run_design_review`) now
carries `ignored_checks` and `ignored_checks_diagnostic`, as `run_drc` reports
them. The summary stays `null` when no report is available.
`ignored_checks` lists the keys of the checks KiCad's DRC report says the run
ignored, in KiCad's order. KiCad does not report a finding for an ignored
check, so read a `READY` or `LOOKS GOOD` verdict beside this list. `[]` means
the report listed no ignored checks. `ignored_checks: null` inside a summary
means the report gave no usable list, not that every check ran;
`ignored_checks_diagnostic` explains a list that could not be decoded. The
verdicts do not change.
