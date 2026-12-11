### `run_drc` and `get_drc_violations` name the rules KiCad stopped recording (minor release)

KiCad 10.0.6 and later keep at most 499 violations of `clearance` and of
`unconnected_items` in a DRC run, and 199 of any other rule; before 10.0.6 a run can
record more. Both tools now return `rules_at_kicad_limit`, an object keyed by rule
name, the `rule` of each finding, giving the count in the report of each rule that
reached its limit. Read that count, and every total that includes it, as a floor:
the board may break the rule more often. `{}` means no rule in the report reached
its limit. The counts in the response are unchanged.

KiCad spends the limit on excluded violations too, and its report leaves them out
by default, so a rule with exclusions can stop below its limit without being named.
