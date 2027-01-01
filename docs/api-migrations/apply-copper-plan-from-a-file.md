### `apply_copper` reads a plan from a file and lists up to `limit` items (minor release)

Issue #1974. `apply_copper` takes `file`, the path of a JSON file, absolute or relative to
the board's directory, holding one object with `tracks`, `arcs`, `vias` and `remove`, each
as in the call, and no other key. None of those arguments may be given beside it. Once
links are resolved, `board` must be a `.kicad_pcb` file and the plan file must be a
regular file of at most 8 MiB in its directory or below. A fault in the file is refused as
the same fault in the call is, the message naming the file.

The `plan_revision` covers the file's path and bytes. The apply reads the file again,
whether it names it or gives the revision alone. The revision alone works only while the
server process keeps that dry run, one of its last 8: otherwise it is `invalid_argument`,
and the apply must give `file` too. A fault in a file it names is refused as in a dry run
(`file_not_found` when it is gone or may not be read); any other change since the dry run
is `stale_target`. Answers for a plan from a file have `file`, its resolved path; a
refusal for copper conflicts has it too.

The answers of a dry run and an apply now list at most `limit` items (default 50) in each
of `tracks`, `arcs`, `vias` and `removed`, so an answer with more than 50 items in a list
changes. Each list has its `_count`, `_shown` and `_truncated`: `track_count`,
`arc_count`, `via_count`, `removed_count` and so on. The plan, its revision, the kept plan
and the commit take every item, `limit` may stand beside `expected_plan_revision` alone,
and `mutation_outcome_uncertain` still names every UUID. The copper check's conflicts are
not bounded by `limit`, and the apply of a `plan_routed_board_import` plan counts its
items without listing any, as before.
