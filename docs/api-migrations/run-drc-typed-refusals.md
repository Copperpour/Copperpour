### `run_drc` refuses a bad board or report path with specific error kinds (minor release)

Issue #1777. These expected failures of `run_drc` and `get_drc_violations` used to return a
reportable `handler_error`. They now return a specific `error.kind` with the cause and what
to do, and are not captured as issue reports:

| Cause | `error.kind` |
|---|---|
| `kicad-cli` cannot load `board`; its text is in the message | `malformed_file` |
| `board` cannot be read for lack of permission, or `kicad-cli` is not installed | `plan_blocked` |
| `board` is not a name the system allows | `invalid_argument`, field `board` |
| `output` cannot be reached or written, or another program holds the file | `invalid_argument`, field `output` |

When DRC ran and only its report could not be written, the result still has the partial
`outcome` and `source_evidence` it had before, and says whether the live board was
synchronized. After a live synchronization, a failed `kicad-cli` run is still
`mutation_outcome_uncertain`. A `kicad-cli` failure that none of these explain is still a
`handler_error`.

A `board` that cannot be opened is now the reported fault also when `output` is given.
`list_drc_exclusions` returns the same `kicad-cli` refusals. Callers that matched
`handler_error` for these causes should branch on `error.kind`.
